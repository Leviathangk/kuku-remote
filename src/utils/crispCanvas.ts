import {
  type DualYuv444Planes,
  type HybridVideoMaskMeta,
  type Yuv420PlanarFrame,
  reconstructYuv444RgbaCpu,
} from "./h264Decoder.ts";
import {
  HybridTileWatermarkTracker,
  KukuTileDecoder,
  type ParsedTilePatchBatch,
} from "./kukuTileDecoder.ts";

/**
 * Validates and parses an uncompressed v1 `TileMode::Solid` tile header without decoding pixels,
 * so WebGL2 FBO `scissor + clear` and Direct-2D `fillRect` can fill contiguous solid runs directly
 * on the GPU. Malformed or compressed `Solid` headers return `null` so the full decoder still
 * catches them and trips the `decode_error` circuit breaker.
 */
function tryParseSolidTileFast(
  payload: Uint8Array
): { width: number; height: number; r: number; g: number; b: number; a: number } | null {
  if (payload.byteLength < 4) return null;
  const flags = payload[0];
  if ((flags >>> 6) !== 0) return null;
  if (((flags >>> 3) & 7) !== 0) return null;
  if ((flags & 2) !== 0) return null;
  const hasAlpha = (flags & 4) !== 0;
  const channels = hasAlpha ? 4 : 3;
  const is64 = (flags & 1) !== 0;
  let width: number;
  let height: number;
  let hdrLen: number;
  if (is64) {
    width = 64;
    height = 64;
    hdrLen = 1;
  } else {
    if (payload.byteLength < 3) return null;
    width = payload[1] + 1;
    height = payload[2] + 1;
    hdrLen = 3;
    if (width < 1 || width > 128 || height < 1 || height > 128) return null;
  }
  if (payload.byteLength !== hdrLen + channels) return null;
  return {
    width,
    height,
    r: payload[hdrLen],
    g: payload[hdrLen + 1],
    b: payload[hdrLen + 2],
    a: hasAlpha ? payload[hdrLen + 3] : 255,
  };
}

/**
 * HiDPI Retina + WebGL Contrast-Adaptive Sharpening framebuffer presenter for KuKu Remote.
 *
 * Uploads incoming RGBA8888 / hardware WebCodecs guest frames directly to a GPU texture
 * (`texSubImage2D`), switches dynamically between hardware nearest-neighbor (`gl.NEAREST`,
 * `uSharpen = 0.0`) at integer physical scales (`1:1`, `2x`, `3x`) and linear + subtle CAS
 * sharpening at fractional scales, and blits live ~14fps downsampled frames to `StageMinimap`
 * BEFORE closing `VideoFrame`.
 */
export class CrispFrameRenderer {
  private canvas: HTMLCanvasElement;
  private gl: WebGLRenderingContext | null = null;
  private isWebGL2 = false;
  private ctx2d: CanvasRenderingContext2D | null = null;
  private offscreen2dCanvas: HTMLCanvasElement | null = null;
  private offscreen2dCtx: CanvasRenderingContext2D | null = null;
  private minimapCanvas: HTMLCanvasElement | null = null;
  private minimapCtx: CanvasRenderingContext2D | null = null;
  private minimapRgbaStagingCanvas: HTMLCanvasElement | null = null;
  private minimapRgbaStagingCtx: CanvasRenderingContext2D | null = null;
  private lastMinimapBlitAt = 0;
  private pixelated = false;
  private currentFilterNearest = false;
  private webglVideoFrameUnsupported = false;
  private isWindows: boolean;
  private isAndroid: boolean;
  private isIos: boolean;
  private preferDirect2dVideo: boolean;
  private reusableImageData: ImageData | null = null;
  private lastRgbaSnapshot: { data: Uint8Array; w: number; h: number } | null = null;
  private program: WebGLProgram | null = null;
  private texture: WebGLTexture | null = null;
  private vbo: WebGLBuffer | null = null;
  private uTexelSizeLoc: WebGLUniformLocation | null = null;
  private uDownscaleLoc: WebGLUniformLocation | null = null;
  private uSharpenLoc: WebGLUniformLocation | null = null;
  private yuvProgram: WebGLProgram | null = null;
  private yuvFailed = false;
  private yuvMainYTex: WebGLTexture | null = null;
  private yuvMainUvTex: WebGLTexture | null = null;
  private yuvMainVTex: WebGLTexture | null = null;
  private yuvAuxYTex: WebGLTexture | null = null;
  private yuvAuxUvTex: WebGLTexture | null = null;
  private yuvAuxVTex: WebGLTexture | null = null;
  private yuvMainYLoc: WebGLUniformLocation | null = null;
  private yuvMainUvLoc: WebGLUniformLocation | null = null;
  private yuvMainVLoc: WebGLUniformLocation | null = null;
  private yuvAuxYLoc: WebGLUniformLocation | null = null;
  private yuvAuxUvLoc: WebGLUniformLocation | null = null;
  private yuvAuxVLoc: WebGLUniformLocation | null = null;
  private yuvSizeLoc: WebGLUniformLocation | null = null;
  private yuvChromaModeLoc: WebGLUniformLocation | null = null;
  private yuvTexW = 0;
  private yuvTexH = 0;
  private yuvMainAllocatedMode = -1;
  private yuvAuxAllocatedMode = -1;
  private lastRenderWasDualYuv444 = false;
  private lastDualChromaMode: [number, number] = [-1, -1];
  private yuvCpuRgbaScratch: Uint8Array | null = null;
  private yuvWebglRowScratch: Uint8Array | null = null;
  private maxGlDim = 4096;
  private texW = 0;
  private texH = 0;
  private cssW = 0;
  private cssH = 0;
  private devicePixelW = 0;
  private devicePixelH = 0;
  private lastCssResizeAt = 0;
  private readonly d2dLayout = { targetW: 0, targetH: 0 };
  private readonly glLayout = { targetW: 0, targetH: 0, vx: 0, vy: 0, vw: 0, vh: 0 };
  private resizeObserver: ResizeObserver | null = null;
  private resizeRaf = 0;
  private resizeSettleTimer = 0;
  private last2dFrameW = 0;
  private last2dFrameH = 0;
  private offscreen2dHasFrame = false;
  private offscreen2dDirtyFromMain = false;
  private glFailed = false;
  private webglTainted = false;
  private hybridEnabled = false;
  private onHybridCircuitBreak: ((reason: string) => void) | null = null;
  private hybridDecoder: KukuTileDecoder | null = null;
  private readonly hybridWatermarks = new HybridTileWatermarkTracker();
  private hybridFbo: WebGLFramebuffer | null = null;
  private hybridMoveReadFbo: WebGLFramebuffer | null = null;
  private hybridVideoStageTex: WebGLTexture | null = null;
  private hybridMaskTex: WebGLTexture | null = null;
  private hybridMaskProgram: WebGLProgram | null = null;
  private hybridMaskScreenPxLoc: WebGLUniformLocation | null = null;
  private hybridMaskIsKfLoc: WebGLUniformLocation | null = null;
  private hybridMaskVideoLoc: WebGLUniformLocation | null = null;
  private hybridMaskTexLoc: WebGLUniformLocation | null = null;
  private hybridStageW = 0;
  private hybridStageH = 0;
  private hybridMaskColsBytes = 0;
  private hybridMaskRows = 0;
  private hybridCanvasW = 0;
  private hybridCanvasH = 0;
  private hybridFboBoundW = 0;
  private hybridFboBoundH = 0;
  private hybridMoveFboBoundW = 0;
  private hybridMoveFboBoundH = 0;
  private hybridGlFailed = false;
  private hybridTileDecodeEmaMs = 0;
  private hybridSlowBatchStreak = 0;
  private hybridSevereSpikeTimestamps: number[] = [];
  private hybridDecodedBatchCount = 0;
  private hybridDiagKeyframes = 0;
  private hybridDiagMaskedFrames = 0;
  private hybridDiagBatches = 0;
  private hybridDiagTilesApplied = 0;
  private hybridDiagStaleDropped = 0;
  private hybridDiagMoveRects = 0;
  private hybridDiagMaxDecodeMs = 0;
  private hybrid2dPatchImageData: ImageData | null = null;
  private hybridStripBuf: Uint8Array | null = null;
  private hybrid2dStripImageData: ImageData | null = null;
  private hybrid2dMoveScratchCanvas: HTMLCanvasElement | null = null;
  private hybrid2dMoveScratchCtx: CanvasRenderingContext2D | null = null;
  private hybrid2dTileStageCanvas: HTMLCanvasElement | null = null;
  private hybrid2dTileStageCtx: CanvasRenderingContext2D | null = null;
  private onContextLostBound: ((e: Event) => void) | null = null;
  private onContextRestoredBound: () => void;

  constructor(canvas: HTMLCanvasElement, forceDirect2d = false) {
    this.canvas = canvas;
    this.pixelated = canvas.dataset.pixelated === "1";
    this.isWindows =
      typeof navigator !== "undefined" && /\bWindows\b/i.test(navigator.userAgent);
    this.isAndroid =
      typeof navigator !== "undefined" && /\bAndroid\b/i.test(navigator.userAgent);
    this.isIos =
      typeof navigator !== "undefined" &&
      (/\b(?:iPhone|iPad|iPod)\b/i.test(navigator.userAgent) ||
        (/Macintosh/i.test(navigator.platform || navigator.userAgent) &&
          (navigator.maxTouchPoints ?? 0) > 1));
    this.onContextRestoredBound = () => {
      this.gl = null;
      this.isWebGL2 = false;
      this.glFailed = false;
      this.yuvFailed = false;
      this.currentFilterNearest = false;
      this.initWebGL();
    };
    // CRITICAL WINDOWS, ANDROID & iOS STABILITY + 60FPS RULE:
    // - On Windows WebView2 (ANGLE over D3D11), uploading hardware `D3D11VideoDecoder` `VideoFrame`s
    //   into WebGL or holding `VideoFrame` across frames exhausts D3D11 keyed-mutex slices in ~3s.
    // - On Android WebView (`ImageReaderGLOwner`), `AImageReader` only has `maxImages = 3` hardware
    //   output buffers, and WebGL1 `texSubImage2D` forces an extra YUV->RGBA FBO copy + high-DPR
    //   5-tap fragment shader pass.
    // - On iOS WKWebView, Retina `dpr = 3` scales WebGL backing buffers up to 2880px + runs a 5-tap
    //   sharpen shader + IOSurface-to-WebGL1 texture readback on every frame. Direct 2D Canvas
    //   (`alpha: false`) composites hardware `VideoFrame`s via CoreGraphics/Metal in <0.5ms!
    this.preferDirect2dVideo =
      forceDirect2d || this.isWindows || this.isAndroid || this.isIos;
    const initRect = canvas.getBoundingClientRect();
    this.cssW = initRect.width;
    this.cssH = initRect.height;
    if (typeof ResizeObserver !== "undefined") {
      this.resizeObserver = new ResizeObserver((entries) => {
        const entry = entries[0];
        if (entry) {
          const nextW = entry.contentRect.width;
          const nextH = entry.contentRect.height;
          const dpBox = (
            entry as ResizeObserverEntry & {
              devicePixelContentBoxSize?: ReadonlyArray<ResizeObserverSize>;
            }
          ).devicePixelContentBoxSize?.[0];
          const nextDpW = dpBox && dpBox.inlineSize > 0 ? Math.round(dpBox.inlineSize) : 0;
          const nextDpH = dpBox && dpBox.blockSize > 0 ? Math.round(dpBox.blockSize) : 0;
          const dpChanged =
            nextDpW > 0 &&
            nextDpH > 0 &&
            (nextDpW !== this.devicePixelW || nextDpH !== this.devicePixelH);
          const sizeChanged =
            dpChanged ||
            Math.abs(nextW - this.cssW) > 0.25 ||
            Math.abs(nextH - this.cssH) > 0.25;
          if (sizeChanged) {
            this.lastCssResizeAt =
              typeof performance !== "undefined" ? performance.now() : Date.now();
          }
          this.cssW = nextW;
          this.cssH = nextH;
          if (nextDpW > 0 && nextDpH > 0) {
            this.devicePixelW = nextDpW;
            this.devicePixelH = nextDpH;
          }
          const hasResidentGl = this.texW > 0 && this.texH > 0;
          const hasResident2d = this.last2dFrameW > 0 && this.last2dFrameH > 0;
          if ((hasResidentGl || hasResident2d) && !this.resizeRaf) {
            this.resizeRaf = window.requestAnimationFrame(() => {
              this.resizeRaf = 0;
              this.redrawResidentFrame(false);
            });
          }
          if (sizeChanged && (hasResidentGl || hasResident2d)) {
            if (this.resizeSettleTimer) {
              window.clearTimeout(this.resizeSettleTimer);
            }
            this.resizeSettleTimer = window.setTimeout(() => {
              this.resizeSettleTimer = 0;
              this.redrawResidentFrame(true);
            }, 110);
          }
        }
      });
      try {
        this.resizeObserver.observe(canvas, { box: "device-pixel-content-box" });
      } catch {
        this.resizeObserver.observe(canvas);
      }
    }
    if (!this.preferDirect2dVideo) {
      this.onContextLostBound = (e: Event) => {
        e.preventDefault();
        this.program = null;
        this.texture = null;
        this.vbo = null;
        this.uTexelSizeLoc = null;
        this.uDownscaleLoc = null;
        this.uSharpenLoc = null;
        this.yuvProgram = null;
        this.yuvMainYTex = null;
        this.yuvMainUvTex = null;
        this.yuvMainVTex = null;
        this.yuvAuxYTex = null;
        this.yuvAuxUvTex = null;
        this.yuvAuxVTex = null;
        this.yuvMainYLoc = null;
        this.yuvMainUvLoc = null;
        this.yuvMainVLoc = null;
        this.yuvAuxYLoc = null;
        this.yuvAuxUvLoc = null;
        this.yuvAuxVLoc = null;
        this.yuvSizeLoc = null;
        this.yuvChromaModeLoc = null;
        this.texW = 0;
        this.texH = 0;
        this.yuvTexW = 0;
        this.yuvTexH = 0;
        this.yuvMainAllocatedMode = -1;
        this.yuvAuxAllocatedMode = -1;
        this.currentFilterNearest = false;
        this.hybridFbo = null;
        this.hybridMoveReadFbo = null;
        this.hybridVideoStageTex = null;
        this.hybridMaskTex = null;
        this.hybridMaskProgram = null;
        this.hybridStageW = 0;
        this.hybridStageH = 0;
        this.hybridMaskColsBytes = 0;
        this.hybridMaskRows = 0;
        this.hybridCanvasW = 0;
        this.hybridCanvasH = 0;
        this.hybridFboBoundW = 0;
        this.hybridFboBoundH = 0;
        this.hybridMoveFboBoundW = 0;
        this.hybridMoveFboBoundH = 0;
        if (this.hybridEnabled) {
          this.tripHybridCircuitBreaker("compositor_error");
        }
      };
      this.canvas.addEventListener("webglcontextlost", this.onContextLostBound, false);
      this.canvas.addEventListener("webglcontextrestored", this.onContextRestoredBound, false);
      this.initWebGL();
    }
  }

  public isBoundTo(target: HTMLCanvasElement): boolean {
    return this.canvas === target;
  }

  /**
   * Returns `true` when this canvas previously bound a WebGL context (permanently locking out
   * HTML5 `getContext("2d")` on the same DOM element) and that WebGL context is lost or failed.
   * Callers should remount a fresh `<canvas>` DOM element so WebGL (or 2D fallback) recovers cleanly.
   */
  public needsCanvasRemount(): boolean {
    if (this.preferDirect2dVideo || !this.webglTainted) return false;
    const webglBroken =
      this.glFailed ||
      !this.gl ||
      this.gl.isContextLost() ||
      !this.program ||
      !this.texture;
    return webglBroken && !this.ctx2d;
  }

  private resolveIsPixelated(): boolean {
    return this.pixelated || this.canvas.dataset.pixelated === "1";
  }

  public setPixelated(pixelated: boolean): void {
    const prev = this.pixelated;
    this.pixelated = pixelated;
    if (this.ctx2d) {
      this.ctx2d.imageSmoothingEnabled = !pixelated;
      if (!pixelated) {
        this.ctx2d.imageSmoothingQuality = "high";
      }
    }
    this.syncWebGLFilter(pixelated);
    if (prev !== pixelated) {
      this.redrawResidentFrame(true);
    }
  }

  public setMinimapCanvas(canvas: HTMLCanvasElement | null): void {
    if (this.minimapCanvas === canvas) return;
    this.minimapCanvas = canvas;
    this.minimapCtx = null;
    this.lastMinimapBlitAt = 0;
    if (!canvas) return;

    if (this.lastRgbaSnapshot) {
      const snap = this.lastRgbaSnapshot;
      this.blitMinimapFromRgba(
        snap.data.buffer as ArrayBuffer,
        snap.data.byteOffset,
        snap.w,
        snap.h,
        true
      );
    } else if (this.offscreen2dCanvas && this.offscreen2dCanvas.width > 0) {
      this.blitMinimapFromSource(
        this.offscreen2dCanvas,
        this.offscreen2dCanvas.width,
        this.offscreen2dCanvas.height,
        true
      );
    } else if (this.ctx2d && this.canvas.width > 0 && this.canvas.height > 0) {
      this.blitMinimapFromSource(this.canvas, this.canvas.width, this.canvas.height, true);
    }
  }

  private syncWebGLFilter(wantNearest: boolean): void {
    if (!this.gl || this.gl.isContextLost() || !this.texture) return;
    if (this.currentFilterNearest === wantNearest) return;
    const gl = this.gl;
    const filter = wantNearest ? gl.NEAREST : gl.LINEAR;
    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
    this.currentFilterNearest = wantNearest;
  }

  private compute2dBackingSize(
    w: number,
    h: number,
    isPix: boolean,
    forceExact = false
  ): { targetW: number; targetH: number } {
    const dpr =
      typeof window !== "undefined" ? Math.max(1, window.devicePixelRatio || 1) : 1;
    const rect = this.getCachedCssSize();
    const physW =
      this.devicePixelW > 0
        ? this.devicePixelW
        : rect.width > 0
          ? Math.max(1, Math.round(rect.width * dpr))
          : w;
    const physH =
      this.devicePixelH > 0
        ? this.devicePixelH
        : rect.height > 0
          ? Math.max(1, Math.round(rect.height * dpr))
          : h;
    const fitFill = this.canvas.dataset.fitFill === "1";

    let targetW: number;
    let targetH: number;
    const forceNativeHybridDesktop =
      this.hybridEnabled && !this.isIos && !this.isAndroid;
    if (
      isPix ||
      forceNativeHybridDesktop ||
      rect.width <= 0 ||
      rect.height <= 0 ||
      (physW >= w && physH >= h)
    ) {
      targetW = w;
      targetH = h;
    } else {
      let idealW: number;
      let idealH: number;
      if (fitFill) {
        idealW = Math.max(64, physW);
        idealH = Math.max(64, physH);
      } else {
        const scale = Math.min(physW / w, physH / h);
        if (scale >= 1) {
          idealW = w;
          idealH = h;
        } else {
          idealW = Math.max(64, Math.round(w * scale));
          idealH = Math.max(64, Math.round(h * scale));
        }
      }
      const now =
        typeof performance !== "undefined" ? performance.now() : Date.now();
      if (
        !forceExact &&
        now - this.lastCssResizeAt < 90 &&
        this.canvas.width >= 64 &&
        Math.abs(this.canvas.width - idealW) < 48 &&
        Math.abs(this.canvas.height - idealH) < 48
      ) {
        targetW = this.canvas.width;
        targetH = this.canvas.height;
      } else {
        targetW = idealW;
        targetH = idealH;
      }
    }

    // Clamp 2D backing canvas dimensions only when exceeding Safari/WKWebView hard limits (4096 max edge, 16.7M px area).
    if (this.isIos) {
      const maxEdge = 4096;
      const maxArea = 16_777_216;
      if (targetW > maxEdge || targetH > maxEdge || targetW * targetH > maxArea) {
        const capScale = Math.min(
          maxEdge / targetW,
          maxEdge / targetH,
          Math.sqrt(maxArea / (targetW * targetH))
        );
        targetW = Math.max(64, Math.floor(targetW * capScale) & ~1);
        targetH = Math.max(64, Math.floor(targetH * capScale) & ~1);
      }
    }

    // Cap Android Canvas2D backing canvas so pinch-zoom or isPix never allocates a 4K (33.2 MB) software surface.
    if (this.isAndroid) {
      const maxEdge = 2560;
      const maxArea = 2560 * 1440; // 3_686_400 px
      if (targetW > maxEdge || targetH > maxEdge || targetW * targetH > maxArea) {
        const capScale = Math.min(
          maxEdge / targetW,
          maxEdge / targetH,
          Math.sqrt(maxArea / (targetW * targetH))
        );
        targetW = Math.max(16, Math.floor(targetW * capScale) & ~1);
        targetH = Math.max(16, Math.floor(targetH * capScale) & ~1);
      }
    }

    this.d2dLayout.targetW = targetW;
    this.d2dLayout.targetH = targetH;
    return this.d2dLayout;
  }

  private computeWebGLBackingViewport(
    w: number,
    h: number,
    isPix: boolean
  ): { targetW: number; targetH: number; vx: number; vy: number; vw: number; vh: number } {
    let targetW = w;
    let targetH = h;
    let vw = w;
    let vh = h;
    let vx = 0;
    let vy = 0;

    if (!isPix) {
      const dpr =
        typeof window !== "undefined" ? Math.max(1, window.devicePixelRatio || 1) : 1;
      const rect = this.getCachedCssSize();
      const scaleCap = w >= 1920 ? 1.5 : 2.0;
      const maxCapPx = this.maxGlDim;
      const maxBackingW = Math.min(maxCapPx, Math.max(w, Math.round(w * scaleCap)));
      const maxBackingH = Math.min(maxCapPx, Math.max(h, Math.round(h * scaleCap)));
      const physW = rect.width > 0 ? Math.round(rect.width * dpr) : w;
      const physH = rect.height > 0 ? Math.round(rect.height * dpr) : h;
      targetW = Math.max(64, Math.min(maxBackingW, physW));
      targetH = Math.max(64, Math.min(maxBackingH, physH));
      vw = targetW;
      vh = targetH;
      const fitFill = this.canvas.dataset.fitFill === "1";
      const canvasAspect = targetW / Math.max(1, targetH);
      const guestAspect = w / Math.max(1, h);
      if (!fitFill) {
        if (canvasAspect > guestAspect) {
          vw = Math.round(targetH * guestAspect);
          vx = Math.round((targetW - vw) / 2);
        } else {
          vh = Math.round(targetW / guestAspect);
          vy = Math.round((targetH - vh) / 2);
        }
      }
    }

    this.glLayout.targetW = targetW;
    this.glLayout.targetH = targetH;
    this.glLayout.vx = vx;
    this.glLayout.vy = vy;
    this.glLayout.vw = vw;
    this.glLayout.vh = vh;
    return this.glLayout;
  }

  private drawWebGLQuad(
    gl: WebGLRenderingContext,
    w: number,
    h: number,
    isPix: boolean,
    sharpen: boolean
  ): void {
    const { targetW, targetH, vx, vy, vw, vh } = this.glLayout;
    if (vx > 0 || vy > 0) {
      gl.viewport(0, 0, targetW, targetH);
      gl.clearColor(0.02, 0.02, 0.025, 1.0);
      gl.clear(gl.COLOR_BUFFER_BIT);
    }
    const safeVw = Math.max(1, vw);
    const safeVh = Math.max(1, vh);
    gl.viewport(vx, vy, safeVw, safeVh);
    gl.useProgram(this.program);
    const downX = isPix ? 1.0 : w / safeVw;
    const downY = isPix ? 1.0 : h / safeVh;
    const isDownscaling = !isPix && (downX > 1.04 || downY > 1.04);
    const isNativeOneToOne =
      isPix || (Math.abs(vw - w) <= 2 && Math.abs(vh - h) <= 2);
    // Attenuate CAS sharpening as KuKu-GFX converges to bit-exact lossless tiles so scaled/HiDPI
    // ClearType glyphs never pick up artificial unsharp-mask ringing halos.
    let hybridSharpenScale = 1.0;
    if (this.hybridEnabled) {
      const sharpPct = this.getHybridSharpCoveragePct();
      hybridSharpenScale = sharpPct >= 95 ? 0.0 : Math.max(0.0, 1.0 - sharpPct / 95.0);
    }
    const sharpenAmt =
      sharpen && !isNativeOneToOne
        ? (isDownscaling ? 0.36 : 0.45) * hybridSharpenScale
        : 0.0;
    gl.uniform2f(this.uTexelSizeLoc, 1 / w, 1 / h);
    gl.uniform2f(this.uDownscaleLoc, downX, downY);
    gl.uniform1f(this.uSharpenLoc, sharpenAmt);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  private redrawResidentWebGLTexture(sharpen: boolean): void {
    if (!this.gl || this.gl.isContextLost() || !this.program || !this.texture) return;
    const w = this.texW;
    const h = this.texH;
    if (w <= 0 || h <= 0) return;

    const gl = this.gl;
    const isPix = this.resolveIsPixelated();
    this.syncWebGLFilter(isPix);

    const { targetW, targetH } = this.computeWebGLBackingViewport(w, h, isPix);
    if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
      this.canvas.width = targetW;
      this.canvas.height = targetH;
    }

    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    this.drawWebGLQuad(gl, w, h, isPix, sharpen);
  }

  private ensureOffscreen2dSurface(w: number, h: number): CanvasRenderingContext2D | null {
    if (typeof document === "undefined" || w <= 0 || h <= 0) return null;
    if (!this.offscreen2dCanvas) {
      this.offscreen2dCanvas = document.createElement("canvas");
      this.offscreen2dCtx =
        (this.offscreen2dCanvas.getContext("2d", {
          alpha: false,
        } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        this.offscreen2dCanvas.getContext("2d");
    }
    if (this.offscreen2dCanvas.width !== w || this.offscreen2dCanvas.height !== h) {
      this.offscreen2dCanvas.width = w;
      this.offscreen2dCanvas.height = h;
      this.offscreen2dHasFrame = false;
    }
    return this.offscreen2dCtx;
  }

  private redrawResident2dCanvas(forceExact = false): void {
    const w = this.last2dFrameW;
    const h = this.last2dFrameH;
    if (w <= 0 || h <= 0) return;

    if (
      this.offscreen2dDirtyFromMain &&
      !this.isAndroid &&
      !this.isIos &&
      this.canvas.width === w &&
      this.canvas.height === h
    ) {
      const offCtx = this.ensureOffscreen2dSurface(w, h);
      if (offCtx && this.offscreen2dCanvas) {
        try {
          offCtx.drawImage(this.canvas, 0, 0, w, h);
          this.offscreen2dHasFrame = true;
          this.offscreen2dDirtyFromMain = false;
        } catch {
          // ignore transient canvas snapshot error
        }
      }
    }

    if (
      !this.offscreen2dHasFrame ||
      !this.offscreen2dCanvas ||
      this.offscreen2dCanvas.width <= 0 ||
      this.offscreen2dCanvas.height <= 0
    ) {
      if (this.lastRgbaSnapshot && this.lastRgbaSnapshot.w === w && this.lastRgbaSnapshot.h === h) {
        const snap = this.lastRgbaSnapshot;
        this.render(snap.data.buffer as ArrayBuffer, snap.data.byteOffset, snap.w, snap.h, true);
      }
      return;
    }

    const isPix = this.resolveIsPixelated();
    const { targetW, targetH } = this.compute2dBackingSize(w, h, isPix, forceExact);
    if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
      this.canvas.width = targetW;
      this.canvas.height = targetH;
      this.reusableImageData = null;
    }
    if (!this.ctx2d) {
      this.ctx2d =
        (this.canvas.getContext("2d", {
          alpha: false,
        } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        this.canvas.getContext("2d");
    }
    if (!this.ctx2d) return;
    this.ctx2d.imageSmoothingEnabled = !isPix;
    if (!isPix) {
      this.ctx2d.imageSmoothingQuality = "high";
    }
    try {
      this.ctx2d.drawImage(this.offscreen2dCanvas, 0, 0, targetW, targetH);
    } catch {
      // ignore transient draw error
    }
  }

  private redrawResidentFrame(forceExact2d: boolean): void {
    if (
      this.lastRenderWasDualYuv444 &&
      !this.preferDirect2dVideo &&
      this.gl &&
      !this.gl.isContextLost() &&
      this.yuvProgram &&
      this.yuvTexW > 0 &&
      this.yuvTexH > 0
    ) {
      this.redrawResidentDualYuv444WebGL();
      return;
    }
    if (
      !this.preferDirect2dVideo &&
      this.gl &&
      !this.gl.isContextLost() &&
      this.program &&
      this.texture &&
      this.texW > 0 &&
      this.texH > 0
    ) {
      this.redrawResidentWebGLTexture(true);
      return;
    }
    if (this.last2dFrameW > 0 && this.last2dFrameH > 0) {
      this.redrawResident2dCanvas(forceExact2d);
    }
  }

  private blitMinimapFromSource(
    source: CanvasImageSource,
    srcW: number,
    srcH: number,
    force = false
  ): void {
    const mini = this.minimapCanvas;
    if (!mini || srcW <= 0 || srcH <= 0) return;
    const now = typeof performance !== "undefined" ? performance.now() : Date.now();
    if (!force && now - this.lastMinimapBlitAt < 68) return;
    this.lastMinimapBlitAt = now;

    const dpr = typeof window !== "undefined" ? Math.min(2, Math.max(1, window.devicePixelRatio || 1)) : 1;
    const thumbW = Math.round(160 * dpr);
    const thumbH = Math.max(1, Math.round((thumbW * srcH) / srcW));
    if (mini.width !== thumbW || mini.height !== thumbH) {
      mini.width = thumbW;
      mini.height = thumbH;
      this.minimapCtx = null;
    }
    if (!this.minimapCtx) {
      this.minimapCtx =
        (mini.getContext("2d", {
          alpha: false,
        } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        mini.getContext("2d");
      if (this.minimapCtx) {
        this.minimapCtx.imageSmoothingEnabled = true;
        this.minimapCtx.imageSmoothingQuality = "medium";
      }
    }
    if (!this.minimapCtx) return;
    try {
      this.minimapCtx.drawImage(source, 0, 0, thumbW, thumbH);
    } catch {
      // ignore transient draw error
    }
  }

  private blitMinimapFromRgba(
    buf: ArrayBuffer,
    byteOffset: number,
    w: number,
    h: number,
    force = false
  ): void {
    const mini = this.minimapCanvas;
    if (!mini || w <= 0 || h <= 0) return;
    const now = typeof performance !== "undefined" ? performance.now() : Date.now();
    if (!force && now - this.lastMinimapBlitAt < 68) return;

    const byteLen = w * h * 4;
    if (byteOffset + byteLen > buf.byteLength) return;
    if (!this.minimapRgbaStagingCanvas) {
      this.minimapRgbaStagingCanvas = document.createElement("canvas");
      this.minimapRgbaStagingCtx = this.minimapRgbaStagingCanvas.getContext("2d", { alpha: false });
    }
    if (this.minimapRgbaStagingCanvas.width !== w || this.minimapRgbaStagingCanvas.height !== h) {
      this.minimapRgbaStagingCanvas.width = w;
      this.minimapRgbaStagingCanvas.height = h;
    }
    if (!this.minimapRgbaStagingCtx) return;
    const rgba = new Uint8ClampedArray(buf, byteOffset, byteLen);
    this.minimapRgbaStagingCtx.putImageData(new ImageData(rgba, w, h), 0, 0);
    this.blitMinimapFromSource(this.minimapRgbaStagingCanvas, w, h, true);
  }

  private drawFromCanvas(srcCanvas: HTMLCanvasElement): boolean {
    const w = srcCanvas.width;
    const h = srcCanvas.height;
    if (w <= 0 || h <= 0) return false;
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    const ctx =
      this.ctx2d ??
      ((this.canvas.getContext("2d", {
        alpha: false,
      } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        this.canvas.getContext("2d"));
    if (!ctx) return false;
    this.ctx2d = ctx;
    const isPix = this.resolveIsPixelated();
    ctx.imageSmoothingEnabled = !isPix;
    if (!isPix) {
      ctx.imageSmoothingQuality = "high";
    }
    try {
      ctx.drawImage(srcCanvas, 0, 0, w, h);
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Transfers the currently rendered frame to `nextRenderer` when React mounts a new `<canvas>`
   * (e.g. toggling between full remote stage and floating mini-PiP) so the new canvas paints
   * immediately in 0ms without a black flash even on a static desktop!
   */
  public transferStateTo(nextRenderer: CrispFrameRenderer, sharpen = true): boolean {
    nextRenderer.setPixelated(this.pixelated);
    if (this.lastRgbaSnapshot) {
      const snap = this.lastRgbaSnapshot;
      nextRenderer.render(snap.data.buffer as ArrayBuffer, snap.data.byteOffset, snap.w, snap.h, sharpen);
      return true;
    }
    if (
      this.offscreen2dHasFrame &&
      this.offscreen2dCanvas &&
      this.offscreen2dCanvas.width > 0 &&
      this.offscreen2dCanvas.height > 0
    ) {
      return nextRenderer.drawFromCanvas(this.offscreen2dCanvas);
    }
    if (this.canvas.width > 0 && this.canvas.height > 0) {
      return nextRenderer.drawFromCanvas(this.canvas);
    }
    return false;
  }

  /**
   * Captures the currently displayed frame into a detached 2D canvas (capped to `maxLongEdge`)
   * BEFORE `dispose()` tears down WebGL textures or offscreen surfaces, returning the original
   * logical remote dimensions alongside the snapshot canvas.
   */
  public captureSnapshotCanvas(
    maxLongEdge = 1920
  ): { canvas: HTMLCanvasElement; w: number; h: number } | null {
    if (typeof document === "undefined") return null;

    const copyToSnapshot = (
      src: CanvasImageSource,
      sx: number,
      sy: number,
      sw: number,
      sh: number,
      logicalW: number,
      logicalH: number
    ): { canvas: HTMLCanvasElement; w: number; h: number } | null => {
      if (sw <= 0 || sh <= 0 || logicalW <= 0 || logicalH <= 0) return null;
      let outW = Math.round(sw);
      let outH = Math.round(sh);
      if (maxLongEdge > 0 && Math.max(outW, outH) > maxLongEdge) {
        const scale = maxLongEdge / Math.max(outW, outH);
        outW = Math.max(1, Math.round(outW * scale));
        outH = Math.max(1, Math.round(outH * scale));
      }
      if (outW <= 0 || outH <= 0) return null;
      const out = document.createElement("canvas");
      out.width = outW;
      out.height = outH;
      const ctx =
        (out.getContext("2d", {
          alpha: false,
        } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        out.getContext("2d");
      if (!ctx) {
        out.width = 0;
        out.height = 0;
        return null;
      }
      ctx.imageSmoothingEnabled = outW !== sw || outH !== sh;
      if (ctx.imageSmoothingEnabled) {
        ctx.imageSmoothingQuality = "high";
      }
      try {
        ctx.drawImage(src, sx, sy, sw, sh, 0, 0, outW, outH);
        return { canvas: out, w: logicalW, h: logicalH };
      } catch {
        out.width = 0;
        out.height = 0;
        return null;
      }
    };

    // Direct-2D Hybrid path
    if (
      this.preferDirect2dVideo &&
      this.hybridEnabled &&
      this.hybridCanvasW > 0 &&
      this.hybridCanvasH > 0
    ) {
      const hw = this.hybridCanvasW;
      const hh = this.hybridCanvasH;
      if (
        !this.offscreen2dDirtyFromMain &&
        this.offscreen2dHasFrame &&
        this.offscreen2dCanvas &&
        this.offscreen2dCanvas.width >= hw &&
        this.offscreen2dCanvas.height >= hh
      ) {
        const snap = copyToSnapshot(this.offscreen2dCanvas, 0, 0, hw, hh, hw, hh);
        if (snap) return snap;
      }
      if (this.canvas.width > 0 && this.canvas.height > 0) {
        const snap = copyToSnapshot(
          this.canvas,
          0,
          0,
          this.canvas.width,
          this.canvas.height,
          hw,
          hh
        );
        if (snap) return snap;
      }
    }

    // Direct-2D Standard path
    if (this.preferDirect2dVideo) {
      const logicalW = this.last2dFrameW;
      const logicalH = this.last2dFrameH;
      if (logicalW > 0 && logicalH > 0) {
        const useMain = this.offscreen2dDirtyFromMain || !this.offscreen2dHasFrame;
        const src = useMain ? this.canvas : this.offscreen2dCanvas;
        if (src && src.width > 0 && src.height > 0) {
          const snap = copyToSnapshot(src, 0, 0, src.width, src.height, logicalW, logicalH);
          if (snap) return snap;
        }
      }
    }

    // WebGL2 / WebGL1 path (preserveDrawingBuffer: false requires synchronous redraw first)
    if (!this.preferDirect2dVideo && this.gl && !this.gl.isContextLost()) {
      let logicalW = 0;
      let logicalH = 0;
      let didDrawToGl = false;
      if (
        this.lastRenderWasDualYuv444 &&
        this.yuvProgram &&
        this.yuvTexW > 0 &&
        this.yuvTexH > 0
      ) {
        this.redrawResidentDualYuv444WebGL();
        logicalW = this.yuvTexW;
        logicalH = this.yuvTexH;
        didDrawToGl = true;
      } else if (this.hybridEnabled && this.hybridCanvasW > 0 && this.hybridCanvasH > 0) {
        const useGl2Hybrid =
          this.isWebGL2 &&
          this.texture &&
          this.texW === this.hybridCanvasW &&
          this.texH === this.hybridCanvasH;
        if (useGl2Hybrid) {
          this.presentHybridCanvas();
          logicalW = this.hybridCanvasW;
          logicalH = this.hybridCanvasH;
          didDrawToGl = true;
        } else if (
          this.offscreen2dHasFrame &&
          this.offscreen2dCanvas &&
          this.offscreen2dCanvas.width >= this.hybridCanvasW &&
          this.offscreen2dCanvas.height >= this.hybridCanvasH
        ) {
          const snap = copyToSnapshot(
            this.offscreen2dCanvas,
            0,
            0,
            this.hybridCanvasW,
            this.hybridCanvasH,
            this.hybridCanvasW,
            this.hybridCanvasH
          );
          if (snap) return snap;
        } else if (this.program && this.texture && this.texW > 0 && this.texH > 0) {
          this.redrawResidentWebGLTexture(true);
          logicalW = this.texW;
          logicalH = this.texH;
          didDrawToGl = true;
        }
      } else if (this.program && this.texture && this.texW > 0 && this.texH > 0) {
        this.redrawResidentWebGLTexture(true);
        logicalW = this.texW;
        logicalH = this.texH;
        didDrawToGl = true;
      }

      if (didDrawToGl && logicalW > 0 && logicalH > 0 && this.canvas.width > 0 && this.canvas.height > 0) {
        const cw = this.canvas.width;
        const ch = this.canvas.height;
        const rawVx = this.glLayout.vw > 0 ? this.glLayout.vx : 0;
        const rawVy = this.glLayout.vh > 0 ? this.glLayout.vy : 0;
        const rawVw = this.glLayout.vw > 0 ? this.glLayout.vw : cw;
        const rawVh = this.glLayout.vh > 0 ? this.glLayout.vh : ch;
        const sx = Math.max(0, Math.min(cw - 1, Math.round(rawVx)));
        // WebGL viewport origin is bottom-left while Canvas2D drawImage source origin is top-left.
        const rawTopY = ch - rawVy - rawVh;
        const sy = Math.max(0, Math.min(ch - 1, Math.round(rawTopY)));
        const sw = Math.max(1, Math.min(cw - sx, Math.round(rawVw)));
        const sh = Math.max(1, Math.min(ch - sy, Math.round(rawVh)));
        const snap = copyToSnapshot(this.canvas, sx, sy, sw, sh, logicalW, logicalH);
        if (snap) return snap;
      }
    }

    // Software RGBA fallback
    if (this.lastRgbaSnapshot) {
      const { data, w, h } = this.lastRgbaSnapshot;
      const expected = w * h * 4;
      if (w > 0 && h > 0 && data.byteLength >= expected) {
        const staging = document.createElement("canvas");
        staging.width = w;
        staging.height = h;
        const sCtx =
          (staging.getContext("2d", {
            alpha: false,
          } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
          staging.getContext("2d");
        if (sCtx) {
          try {
            const clamped = new Uint8ClampedArray(data.buffer as ArrayBuffer, data.byteOffset, expected);
            sCtx.putImageData(new ImageData(clamped, w, h), 0, 0);
            const snap = copyToSnapshot(staging, 0, 0, w, h, w, h);
            staging.width = 0;
            staging.height = 0;
            if (snap) return snap;
          } catch {
            staging.width = 0;
            staging.height = 0;
          }
        } else {
          staging.width = 0;
          staging.height = 0;
        }
      }
    }

    return null;
  }

  /**
   * Paints a previously captured tab snapshot onto this renderer's canvas without altering
   * `hybridCanvasW` / `hybridCanvasH` (so the first live KuKu-GFX hybrid frame cleanly triggers
   * `canvasChanged = true` -> keyframe reset).
   */
  public renderSnapshot(
    source: HTMLCanvasElement,
    logicalW: number,
    logicalH: number,
    sharpen = true
  ): boolean {
    if (!source || source.width <= 0 || source.height <= 0 || logicalW <= 0 || logicalH <= 0) {
      return false;
    }
    this.lastRgbaSnapshot = null;
    const isPix = this.resolveIsPixelated();

    // WebGL path (NEVER call getContext("2d") on a WebGL-bound canvas!)
    if (!this.preferDirect2dVideo) {
      if (this.gl && !this.gl.isContextLost() && (!this.program || !this.texture)) {
        this.initWebGL();
      }
      if (this.gl && !this.gl.isContextLost() && this.program && this.texture) {
        const gl = this.gl;
        this.syncWebGLFilter(isPix);
        const { targetW, targetH } = this.computeWebGLBackingViewport(logicalW, logicalH, isPix);
        if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
          this.canvas.width = targetW;
          this.canvas.height = targetH;
        }
        try {
          gl.bindFramebuffer(gl.FRAMEBUFFER, null);
          gl.activeTexture(gl.TEXTURE0);
          gl.bindTexture(gl.TEXTURE_2D, this.texture);
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source);
          if (this.vbo) {
            gl.bindBuffer(gl.ARRAY_BUFFER, this.vbo);
            gl.enableVertexAttribArray(0);
            gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
          }
        } catch {
          return false;
        }
        this.texW = source.width;
        this.texH = source.height;
        this.lastRenderWasDualYuv444 = false;
        // Intentionally leave `this.hybridCanvasW` / `this.hybridCanvasH` untouched (0 on fresh renderer)
        // so the first live KuKu-GFX hybrid frame triggers `canvasChanged = true` -> `isKf = true`.
        this.drawWebGLQuad(gl, logicalW, logicalH, isPix, sharpen);
        return true;
      }
      // Do not fall through to getContext("2d") if a WebGL context is already bound to this canvas.
      if (this.gl) {
        return false;
      }
    }

    // Direct-2D path
    this.last2dFrameW = logicalW;
    this.last2dFrameH = logicalH;
    const { targetW, targetH } = this.compute2dBackingSize(logicalW, logicalH, isPix);
    if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
      this.canvas.width = targetW;
      this.canvas.height = targetH;
      this.reusableImageData = null;
    }
    if (!this.ctx2d) {
      this.ctx2d =
        (this.canvas.getContext("2d", {
          alpha: false,
        } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        this.canvas.getContext("2d");
    }
    if (!this.ctx2d) return false;
    this.ctx2d.imageSmoothingEnabled = !isPix;
    if (!isPix) {
      this.ctx2d.imageSmoothingQuality = "high";
    }
    try {
      this.ctx2d.drawImage(source, 0, 0, targetW, targetH);
    } catch {
      return false;
    }
    const offCtx = this.ensureOffscreen2dSurface(logicalW, logicalH);
    if (offCtx && this.offscreen2dCanvas) {
      offCtx.imageSmoothingEnabled = !isPix;
      if (!isPix) {
        offCtx.imageSmoothingQuality = "high";
      }
      try {
        offCtx.drawImage(source, 0, 0, logicalW, logicalH);
        this.offscreen2dHasFrame = true;
        this.offscreen2dDirtyFromMain = false;
      } catch {
        this.offscreen2dDirtyFromMain = true;
      }
    }
    return true;
  }

  private releaseHeldVideoFrame() {
    // No-op: hardware `VideoFrame`s are now closed immediately after render on every platform
    // so bounded decoder output pools (`Android AImageReader`, `Windows D3D11VA`, `VT`) never starve.
  }

  private getCachedCssSize(): { width: number; height: number } {
    if (this.cssW > 0 && this.cssH > 0) {
      return { width: this.cssW, height: this.cssH };
    }
    const rect = this.canvas.getBoundingClientRect();
    this.cssW = rect.width;
    this.cssH = rect.height;
    return { width: this.cssW, height: this.cssH };
  }

  private initWebGL() {
    if (
      (this.gl && !this.gl.isContextLost() && this.program && this.texture) ||
      this.glFailed
    ) {
      return;
    }
    this.webglTainted = true;
    // Note: Keep `desynchronized: false` on Windows so ANGLE's DXGI flip-model swapchain stays
    // synchronized with DWM (eliminating Multiplane Overlay MPO flashes and mid-scanout tearing!).
    const attrs: WebGLContextAttributes = {
      alpha: false,
      antialias: false,
      depth: false,
      stencil: false,
      preserveDrawingBuffer: false,
      desynchronized: !this.isWindows,
      powerPreference: "high-performance",
    };
    let gl: WebGLRenderingContext | null = null;
    if (this.gl && !this.gl.isContextLost()) {
      gl = this.gl;
    } else {
      const gl2 = this.canvas.getContext("webgl2", attrs) as WebGL2RenderingContext | null;
      if (gl2) {
        gl = gl2;
        this.isWebGL2 = true;
      } else {
        gl = this.canvas.getContext("webgl", attrs);
        this.isWebGL2 = false;
      }
    }
    if (!gl) {
      this.glFailed = true;
      return;
    }
    this.gl = gl;
    if (gl.isContextLost()) {
      return;
    }

    const maxRb = Number(gl.getParameter(gl.MAX_RENDERBUFFER_SIZE)) || 4096;
    const maxTex = Number(gl.getParameter(gl.MAX_TEXTURE_SIZE)) || 4096;
    this.maxGlDim = Math.min(5120, Math.max(2880, Math.min(maxRb, maxTex)));

    const vsSrc = `
      attribute vec2 aPos;
      varying vec2 vUv;
      void main() {
        vUv = vec2(aPos.x * 0.5 + 0.5, 0.5 - aPos.y * 0.5);
        gl_Position = vec4(aPos, 0.0, 1.0);
      }
    `;
    const fsSrc = `
      #ifdef GL_FRAGMENT_PRECISION_HIGH
      precision highp float;
      #else
      precision mediump float;
      #endif
      uniform sampler2D uTex;
      uniform vec2 uTexelSize;
      uniform vec2 uDownscale;
      uniform float uSharpen;
      varying vec2 vUv;
      void main() {
        bool isDown = (uDownscale.x > 1.04 || uDownscale.y > 1.04);
        vec3 c;
        if (isDown) {
          vec2 q = uDownscale * uTexelSize * 0.25;
          vec3 c0 = texture2D(uTex, vUv + vec2(-q.x, -q.y)).rgb;
          vec3 c1 = texture2D(uTex, vUv + vec2( q.x, -q.y)).rgb;
          vec3 c2 = texture2D(uTex, vUv + vec2(-q.x,  q.y)).rgb;
          vec3 c3 = texture2D(uTex, vUv + vec2( q.x,  q.y)).rgb;
          c = (c0 + c1 + c2 + c3) * 0.25;
        } else {
          c = texture2D(uTex, vUv).rgb;
        }
        if (uSharpen <= 0.001) {
          gl_FragColor = vec4(c, 1.0);
          return;
        }
        vec2 stepUv = (isDown ? uDownscale : vec2(1.0, 1.0)) * uTexelSize;
        vec3 n = texture2D(uTex, vUv + vec2(0.0, -stepUv.y)).rgb;
        vec3 s = texture2D(uTex, vUv + vec2(0.0,  stepUv.y)).rgb;
        vec3 w = texture2D(uTex, vUv + vec2(-stepUv.x, 0.0)).rgb;
        vec3 e = texture2D(uTex, vUv + vec2( stepUv.x, 0.0)).rgb;

        vec3 blur = (n + s + w + e) * 0.25;
        vec3 high = c - blur;
        vec3 minN = min(c, min(min(n, s), min(w, e)));
        vec3 maxN = max(c, max(max(n, s), max(w, e)));
        vec3 sharpened = clamp(c + high * uSharpen, minN * 0.96, maxN * 1.04);
        gl_FragColor = vec4(clamp(sharpened, 0.0, 1.0), 1.0);
      }
    `;

    const compile = (type: number, src: string): WebGLShader | null => {
      const sh = gl.createShader(type);
      if (!sh) return null;
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        gl.deleteShader(sh);
        return null;
      }
      return sh;
    };

    const vs = compile(gl.VERTEX_SHADER, vsSrc);
    const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
    if (!vs || !fs) {
      this.glFailed = true;
      return;
    }

    const prog = gl.createProgram();
    if (!prog) {
      this.glFailed = true;
      return;
    }
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.bindAttribLocation(prog, 0, "aPos");
    gl.linkProgram(prog);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      gl.deleteProgram(prog);
      this.glFailed = true;
      return;
    }

    const vbo = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]),
      gl.STATIC_DRAW
    );
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    const isPix = this.resolveIsPixelated();
    const initFilter = isPix ? gl.NEAREST : gl.LINEAR;
    const tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, initFilter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, initFilter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

    this.gl = gl;
    this.program = prog;
    this.texture = tex;
    this.vbo = vbo;
    this.currentFilterNearest = isPix;
    this.uTexelSizeLoc = gl.getUniformLocation(prog, "uTexelSize");
    this.uDownscaleLoc = gl.getUniformLocation(prog, "uDownscale");
    this.uSharpenLoc = gl.getUniformLocation(prog, "uSharpen");
  }

  public render(
    buf: ArrayBuffer,
    byteOffset: number,
    w: number,
    h: number,
    sharpen = true
  ) {
    this.lastRenderWasDualYuv444 = false;
    this.releaseHeldVideoFrame();
    const byteLen = w * h * 4;
    if ((!this.preferDirect2dVideo || this.minimapCanvas) && byteLen > 0 && byteOffset + byteLen <= buf.byteLength) {
      const copy = new Uint8Array(byteLen);
      copy.set(new Uint8Array(buf, byteOffset, byteLen));
      this.lastRgbaSnapshot = { data: copy, w, h };
    }
    if (this.minimapCanvas) {
      this.blitMinimapFromRgba(buf, byteOffset, w, h);
    }

    const isPix = this.resolveIsPixelated();
    if (
      !this.preferDirect2dVideo &&
      this.gl &&
      !this.gl.isContextLost() &&
      (!this.program || !this.texture)
    ) {
      this.initWebGL();
    }
    if (this.gl && !this.gl.isContextLost() && this.program && this.texture) {
      const gl = this.gl;
      this.syncWebGLFilter(isPix);

      const { targetW, targetH } = this.computeWebGLBackingViewport(w, h, isPix);
      if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
        this.canvas.width = targetW;
        this.canvas.height = targetH;
      }

      gl.bindTexture(gl.TEXTURE_2D, this.texture);
      const pixels = new Uint8Array(buf, byteOffset, w * h * 4);
      if (this.texW !== w || this.texH !== h) {
        gl.texImage2D(
          gl.TEXTURE_2D,
          0,
          gl.RGBA,
          w,
          h,
          0,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          pixels
        );
        this.texW = w;
        this.texH = h;
      } else {
        gl.texSubImage2D(
          gl.TEXTURE_2D,
          0,
          0,
          0,
          w,
          h,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          pixels
        );
      }

      this.drawWebGLQuad(gl, w, h, isPix, sharpen);
      return;
    }

    this.last2dFrameW = w;
    this.last2dFrameH = h;
    const { targetW, targetH } = this.compute2dBackingSize(w, h, isPix);
    if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
      this.canvas.width = targetW;
      this.canvas.height = targetH;
      this.reusableImageData = null;
    }
    const ctx =
      this.ctx2d ??
      ((this.canvas.getContext("2d", {
        alpha: false,
      } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        this.canvas.getContext("2d"));
    if (ctx && byteLen > 0 && byteOffset + byteLen <= buf.byteLength) {
      this.ctx2d = ctx;
      ctx.imageSmoothingEnabled = !isPix;
      if (!isPix) {
        ctx.imageSmoothingQuality = "high";
      }
      const src = new Uint8Array(buf, byteOffset, byteLen);
      const iosExceeds4k =
        this.isIos && (w > 4096 || h > 4096 || w * h > 16_777_216);
      if (targetW === w && targetH === h) {
        if (
          !this.reusableImageData ||
          this.reusableImageData.width !== w ||
          this.reusableImageData.height !== h
        ) {
          this.reusableImageData = ctx.createImageData(w, h);
        }
        this.reusableImageData.data.set(src);
        ctx.putImageData(this.reusableImageData, 0, 0);
        if (!this.isAndroid && !this.isIos) {
          this.offscreen2dDirtyFromMain = true;
        }
      } else if (!iosExceeds4k) {
        const offCtx = this.ensureOffscreen2dSurface(w, h);
        if (offCtx && this.offscreen2dCanvas) {
          if (
            !this.reusableImageData ||
            this.reusableImageData.width !== w ||
            this.reusableImageData.height !== h
          ) {
            this.reusableImageData = offCtx.createImageData(w, h);
          }
          this.reusableImageData.data.set(src);
          offCtx.putImageData(this.reusableImageData, 0, 0);
          this.offscreen2dHasFrame = true;
          this.offscreen2dDirtyFromMain = false;
          ctx.imageSmoothingEnabled = !isPix;
          if (!isPix) {
            ctx.imageSmoothingQuality = "high";
          }
          ctx.drawImage(this.offscreen2dCanvas, 0, 0, targetW, targetH);
        }
      } else {
        if (
          !this.reusableImageData ||
          this.reusableImageData.width !== targetW ||
          this.reusableImageData.height !== targetH
        ) {
          this.reusableImageData = ctx.createImageData(targetW, targetH);
        }
        const dst = this.reusableImageData.data;
        const src32 = new Uint32Array(buf, byteOffset, Math.floor(byteLen / 4));
        const dst32 = new Uint32Array(dst.buffer, dst.byteOffset, targetW * targetH);
        for (let dy = 0; dy < targetH; dy++) {
          const sy = Math.min(h - 1, Math.floor((dy * h) / targetH));
          const rowOff = sy * w;
          const outOff = dy * targetW;
          for (let dx = 0; dx < targetW; dx++) {
            const sx = Math.min(w - 1, Math.floor((dx * w) / targetW));
            dst32[outOff + dx] = src32[rowOff + sx] ?? 0;
          }
        }
        ctx.putImageData(this.reusableImageData, 0, 0);
      }
    }
  }

  /**
   * Uploads and draws a hardware-decoded WebCodecs `VideoFrame` (and blits downsampled minimap
   * preview if active), then IMMEDIATELY closes `frame` so bounded hardware decoder output pools
   * (`Android AImageReader maxImages=3`, `Windows D3D11VA`, `VideoToolbox`) are never starved.
   */
  public isHybridGfxEnabled(): boolean {
    return this.hybridEnabled;
  }

  private ensureHybridDecoder(): KukuTileDecoder {
    if (!this.hybridDecoder) {
      const dec = new KukuTileDecoder();
      dec.requestWasmAcceleration();
      this.hybridDecoder = dec;
    }
    return this.hybridDecoder;
  }

  public setHybridGfxEnabled(
    enabled: boolean,
    onCircuitBreak?: (reason: string) => void
  ): void {
    if (onCircuitBreak !== undefined) {
      this.onHybridCircuitBreak = onCircuitBreak;
    }
    if (this.hybridEnabled === enabled) {
      return;
    }
    this.hybridEnabled = enabled;
    if (!enabled) {
      this.hybridWatermarks.reset();
      this.hybridCanvasW = 0;
      this.hybridCanvasH = 0;
      this.hybridTileDecodeEmaMs = 0;
      this.resetHybridCpuBreakerCounters();
      this.resetHybridDiagCounters();
      this.hybridDecoder?.dispose();
      this.hybridDecoder = null;
      this.clearHybrid2dScratch();
    } else {
      this.hybridGlFailed = false;
      this.hybridTileDecodeEmaMs = 0;
      this.resetHybridCpuBreakerCounters();
      this.resetHybridDiagCounters();
      this.ensureHybridDecoder();
      if (
        !this.preferDirect2dVideo &&
        this.isWebGL2 &&
        this.gl &&
        !this.gl.isContextLost() &&
        this.texture &&
        this.texW > 0 &&
        this.texH > 0
      ) {
        this.hybridCanvasW = this.texW;
        this.hybridCanvasH = this.texH;
        this.hybridWatermarks.onVideoFrame(this.texW, this.texH, 0, true, undefined, null);
      } else if (this.last2dFrameW > 0 && this.last2dFrameH > 0) {
        const offCtx = this.ensureOffscreen2dSurface(this.last2dFrameW, this.last2dFrameH);
        if (offCtx && this.offscreen2dCanvas && !this.offscreen2dHasFrame) {
          if (this.canvas.width > 0 && this.canvas.height > 0) {
            try {
              offCtx.drawImage(this.canvas, 0, 0, this.last2dFrameW, this.last2dFrameH);
              this.offscreen2dHasFrame = true;
            } catch {
              // ignore transient canvas seed error
            }
          }
        }
        if (this.offscreen2dHasFrame) {
          this.hybridCanvasW = this.last2dFrameW;
          this.hybridCanvasH = this.last2dFrameH;
          this.hybridWatermarks.onVideoFrame(
            this.last2dFrameW,
            this.last2dFrameH,
            0,
            true,
            undefined,
            null
          );
        }
      }
    }
  }

  public getHybridSharpCoveragePct(): number {
    if (!this.hybridEnabled) return 0;
    return this.hybridWatermarks.getSharpCoveragePct();
  }

  public getHybridTileDecodeMs(): number {
    if (!this.hybridEnabled) return 0;
    return Math.round(this.hybridTileDecodeEmaMs * 100) / 100;
  }

  private resetHybridCpuBreakerCounters(): void {
    this.hybridSlowBatchStreak = 0;
    this.hybridSevereSpikeTimestamps = [];
    this.hybridDecodedBatchCount = 0;
  }

  private clearHybrid2dScratch(): void {
    this.hybrid2dPatchImageData = null;
    this.hybridStripBuf = null;
    this.hybrid2dStripImageData = null;
    if (this.hybrid2dMoveScratchCanvas) {
      this.hybrid2dMoveScratchCanvas.width = 0;
      this.hybrid2dMoveScratchCanvas.height = 0;
      this.hybrid2dMoveScratchCanvas = null;
      this.hybrid2dMoveScratchCtx = null;
    }
    if (this.hybrid2dTileStageCanvas) {
      this.hybrid2dTileStageCanvas.width = 0;
      this.hybrid2dTileStageCanvas.height = 0;
      this.hybrid2dTileStageCanvas = null;
      this.hybrid2dTileStageCtx = null;
    }
  }

  private recordHybridBatchTiming(
    decodeStartMs: number,
    tilesApplied: number,
    present: boolean
  ): boolean {
    if (present) {
      this.presentHybridCanvas();
    }
    const nowMs = typeof performance !== "undefined" ? performance.now() : Date.now();
    const totalMs = Math.max(0, nowMs - decodeStartMs);
    this.hybridTileDecodeEmaMs =
      this.hybridTileDecodeEmaMs > 0
        ? this.hybridTileDecodeEmaMs * 0.75 + totalMs * 0.25
        : totalMs;
    if (totalMs > this.hybridDiagMaxDecodeMs) {
      this.hybridDiagMaxDecodeMs = totalMs;
    }
    this.hybridDiagBatches++;
    this.hybridDiagTilesApplied += tilesApplied;
    this.hybridDecodedBatchCount++;
    if (totalMs >= 120) {
      this.hybridSevereSpikeTimestamps.push(nowMs);
    }
    if (this.hybridSevereSpikeTimestamps.length > 0) {
      const cutoff = nowMs - 30_000;
      let keep = 0;
      for (let i = 0; i < this.hybridSevereSpikeTimestamps.length; i++) {
        if (this.hybridSevereSpikeTimestamps[i] >= cutoff) {
          this.hybridSevereSpikeTimestamps[keep++] = this.hybridSevereSpikeTimestamps[i];
        }
      }
      this.hybridSevereSpikeTimestamps.length = keep;
    }
    if (totalMs >= 28) {
      this.hybridSlowBatchStreak++;
    } else {
      this.hybridSlowBatchStreak = 0;
    }
    if (
      this.hybridSevereSpikeTimestamps.length >= 3 ||
      this.hybridSlowBatchStreak >= 6 ||
      (this.hybridDecodedBatchCount >= 12 && this.hybridTileDecodeEmaMs >= 22)
    ) {
      this.tripHybridCircuitBreaker("cpu_overload");
      return false;
    }
    return true;
  }

  private resetHybridDiagCounters(): void {
    this.hybridDiagKeyframes = 0;
    this.hybridDiagMaskedFrames = 0;
    this.hybridDiagBatches = 0;
    this.hybridDiagTilesApplied = 0;
    this.hybridDiagStaleDropped = 0;
    this.hybridDiagMoveRects = 0;
    this.hybridDiagMaxDecodeMs = 0;
  }

  public takeHybridDiagSnapshot(resetWindow = true): {
    enabled: boolean;
    backend: "off" | "webgl2_fbo" | "canvas2d";
    wasmAccel: boolean;
    frameW: number;
    frameH: number;
    backingW: number;
    backingH: number;
    sharpPct: number;
    decodeEmaMs: number;
    maxDecodeMs: number;
    keyframes: number;
    maskedFrames: number;
    batches: number;
    tilesApplied: number;
    staleDropped: number;
    moveRects: number;
  } {
    const backend: "off" | "webgl2_fbo" | "canvas2d" = !this.hybridEnabled
      ? "off"
      : !this.preferDirect2dVideo && this.isWebGL2 && this.gl && !this.gl.isContextLost()
      ? "webgl2_fbo"
      : "canvas2d";
    const snap = {
      enabled: this.hybridEnabled,
      backend,
      wasmAccel: this.hybridDecoder?.isWasmAccelerated() ?? false,
      frameW: this.hybridCanvasW,
      frameH: this.hybridCanvasH,
      backingW: this.canvas.width,
      backingH: this.canvas.height,
      sharpPct: Math.round(this.getHybridSharpCoveragePct() * 10) / 10,
      decodeEmaMs: this.getHybridTileDecodeMs(),
      maxDecodeMs: Math.round(this.hybridDiagMaxDecodeMs * 100) / 100,
      keyframes: this.hybridDiagKeyframes,
      maskedFrames: this.hybridDiagMaskedFrames,
      batches: this.hybridDiagBatches,
      tilesApplied: this.hybridDiagTilesApplied,
      staleDropped: this.hybridDiagStaleDropped,
      moveRects: this.hybridDiagMoveRects,
    };
    if (resetWindow) {
      this.resetHybridDiagCounters();
    }
    return snap;
  }

  public presentHybridCanvas(): void {
    if (!this.hybridEnabled) return;
    const bw = this.hybridCanvasW;
    const bh = this.hybridCanvasH;
    if (bw <= 0 || bh <= 0) return;
    const useGl2 =
      !this.preferDirect2dVideo &&
      this.isWebGL2 &&
      this.gl &&
      !this.gl.isContextLost() &&
      this.texture &&
      this.texW === bw &&
      this.texH === bh;
    if (useGl2) {
      const gl2 = this.gl as unknown as WebGL2RenderingContext;
      const isPix = this.resolveIsPixelated();
      this.syncWebGLFilter(isPix);
      const { targetW, targetH } = this.computeWebGLBackingViewport(bw, bh, isPix);
      if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
        this.canvas.width = targetW;
        this.canvas.height = targetH;
      }
      if (this.vbo) {
        gl2.bindBuffer(gl2.ARRAY_BUFFER, this.vbo);
        gl2.enableVertexAttribArray(0);
        gl2.vertexAttribPointer(0, 2, gl2.FLOAT, false, 0, 0);
      }
      gl2.activeTexture(gl2.TEXTURE0);
      gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
      this.drawWebGLQuad(this.gl!, bw, bh, isPix, true);
      if (this.minimapCanvas) {
        this.blitMinimapFromSource(this.canvas, bw, bh);
      }
      return;
    }
    const offCanvas = this.offscreen2dCanvas;
    if (!offCanvas) return;
    if (!this.ctx2d) {
      this.ctx2d =
        (this.canvas.getContext("2d", {
          alpha: false,
        } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
        this.canvas.getContext("2d");
    }
    if (this.ctx2d) {
      const isPix = this.resolveIsPixelated();
      const { targetW, targetH } = this.compute2dBackingSize(bw, bh, isPix);
      if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
        this.canvas.width = targetW;
        this.canvas.height = targetH;
      }
      const unscaledBlit = targetW === bw && targetH === bh;
      this.ctx2d.imageSmoothingEnabled = !isPix && !unscaledBlit;
      if (!isPix && !unscaledBlit) {
        this.ctx2d.imageSmoothingQuality = this.isAndroid || this.isIos ? "medium" : "high";
      }
      this.ctx2d.drawImage(offCanvas, 0, 0, targetW, targetH);
    }
    if (this.minimapCanvas) {
      this.blitMinimapFromSource(offCanvas, bw, bh, false);
    }
  }

  private tripHybridCircuitBreaker(reason: string): void {
    if (!this.hybridEnabled) return;
    this.hybridEnabled = false;
    this.hybridWatermarks.reset();
    this.hybridCanvasW = 0;
    this.hybridCanvasH = 0;
    this.resetHybridCpuBreakerCounters();
    this.hybridDecoder?.dispose();
    this.hybridDecoder = null;
    this.clearHybrid2dScratch();
    const cb = this.onHybridCircuitBreak;
    if (cb) {
      try {
        cb(reason);
      } catch {
        // ignore listener failure
      }
    }
  }

  private initHybridGlCompositor(): boolean {
    if (this.hybridMaskProgram && this.hybridFbo && this.hybridVideoStageTex && this.hybridMaskTex) {
      return true;
    }
    if (this.hybridGlFailed || !this.isWebGL2 || !this.gl || this.gl.isContextLost()) {
      return false;
    }
    const gl2 = this.gl as unknown as WebGL2RenderingContext;
    // CRITICAL FBO UV: map NDC (-1,-1) -> texel (0,0) so tile (gx, gy) matches texSubImage2D!
    const vsSrc = `#version 300 es
layout(location = 0) in vec2 aPos;
out vec2 v_uv;
void main() {
  v_uv = aPos * 0.5 + 0.5;
  gl_Position = vec4(aPos, 0.0, 1.0);
}`;
    const fsSrc = `#version 300 es
precision highp float;
precision highp usampler2D;
in vec2 v_uv;
uniform sampler2D u_video;
uniform usampler2D u_mask;
uniform uvec2 u_screen_px;
uniform uint u_is_keyframe;
out vec4 fragColor;
void main() {
  if (u_is_keyframe == 0u) {
    uvec2 px = min(uvec2(v_uv * vec2(u_screen_px)), u_screen_px - 1u);
    uvec2 tile_xy = px >> 6u;
    uint byte_x = tile_xy.x >> 3u;
    uint bit_idx = tile_xy.x & 7u;
    uint mask_byte = texelFetch(u_mask, ivec2(int(byte_x), int(tile_xy.y)), 0).r;
    if (((mask_byte >> bit_idx) & 1u) == 0u) {
      discard;
    }
  }
  fragColor = texture(u_video, v_uv);
}`;
    const compile = (type: number, src: string): WebGLShader | null => {
      const sh = gl2.createShader(type);
      if (!sh) return null;
      gl2.shaderSource(sh, src);
      gl2.compileShader(sh);
      if (!gl2.getShaderParameter(sh, gl2.COMPILE_STATUS)) {
        gl2.deleteShader(sh);
        return null;
      }
      return sh;
    };
    const vs = compile(gl2.VERTEX_SHADER, vsSrc);
    const fs = compile(gl2.FRAGMENT_SHADER, fsSrc);
    if (!vs || !fs) {
      if (vs) gl2.deleteShader(vs);
      if (fs) gl2.deleteShader(fs);
      this.hybridGlFailed = true;
      return false;
    }
    const prog = gl2.createProgram();
    if (!prog) {
      gl2.deleteShader(vs);
      gl2.deleteShader(fs);
      this.hybridGlFailed = true;
      return false;
    }
    gl2.attachShader(prog, vs);
    gl2.attachShader(prog, fs);
    gl2.linkProgram(prog);
    gl2.deleteShader(vs);
    gl2.deleteShader(fs);
    if (!gl2.getProgramParameter(prog, gl2.LINK_STATUS)) {
      gl2.deleteProgram(prog);
      this.hybridGlFailed = true;
      return false;
    }
    const fbo = gl2.createFramebuffer();
    const stageTex = this.createNearestGlTexture(gl2 as unknown as WebGLRenderingContext);
    const maskTex = this.createNearestGlTexture(gl2 as unknown as WebGLRenderingContext);
    if (!fbo || !stageTex || !maskTex) {
      if (fbo) gl2.deleteFramebuffer(fbo);
      if (stageTex) gl2.deleteTexture(stageTex);
      if (maskTex) gl2.deleteTexture(maskTex);
      gl2.deleteProgram(prog);
      this.hybridGlFailed = true;
      return false;
    }
    // Initialize maskTex with a valid 1x1 R8UI texture so Keyframe 0 draws never fail
    // WebGL2 integer sampler completeness checks.
    gl2.activeTexture(gl2.TEXTURE1);
    gl2.bindTexture(gl2.TEXTURE_2D, maskTex);
    gl2.pixelStorei(gl2.UNPACK_ALIGNMENT, 1);
    gl2.texImage2D(
      gl2.TEXTURE_2D,
      0,
      gl2.R8UI,
      1,
      1,
      0,
      gl2.RED_INTEGER,
      gl2.UNSIGNED_BYTE,
      new Uint8Array([0xff])
    );
    gl2.activeTexture(gl2.TEXTURE0);
    gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
    this.hybridMaskColsBytes = 1;
    this.hybridMaskRows = 1;
    this.hybridMaskProgram = prog;
    this.hybridFbo = fbo;
    this.hybridVideoStageTex = stageTex;
    this.hybridMaskTex = maskTex;
    this.hybridMaskScreenPxLoc = gl2.getUniformLocation(prog, "u_screen_px");
    this.hybridMaskIsKfLoc = gl2.getUniformLocation(prog, "u_is_keyframe");
    this.hybridMaskVideoLoc = gl2.getUniformLocation(prog, "u_video");
    this.hybridMaskTexLoc = gl2.getUniformLocation(prog, "u_mask");
    return true;
  }

  private isFullGridDirtyMask(w: number, h: number, mask: HybridVideoMaskMeta): boolean {
    const cols = mask.gridCols > 0 ? mask.gridCols : Math.ceil(w / 64);
    const rows = Math.ceil(h / 64);
    if (cols <= 0 || rows <= 0) return false;
    const rowBytes = (cols + 7) >>> 3;
    const bm = mask.dirtyTileBitmap;
    if (bm.byteLength < rowBytes * rows) return false;
    const fullRowBytes = cols >>> 3;
    const remBits = cols & 7;
    const tailMask = remBits === 0 ? 0 : (1 << remBits) - 1;
    for (let gy = 0; gy < rows; gy++) {
      const rowBase = gy * rowBytes;
      for (let bx = 0; bx < fullRowBytes; bx++) {
        if (bm[rowBase + bx] !== 0xff) return false;
      }
      if (remBits > 0 && (bm[rowBase + fullRowBytes] & tailMask) !== tailMask) {
        return false;
      }
    }
    return true;
  }

  private ensureHybrid2dTileStage(minW: number, minH: number): CanvasRenderingContext2D | null {
    if (!this.hybrid2dTileStageCanvas) {
      this.hybrid2dTileStageCanvas = document.createElement("canvas");
      this.hybrid2dTileStageCtx = this.hybrid2dTileStageCanvas.getContext("2d");
    }
    const c = this.hybrid2dTileStageCanvas;
    if (c.width < minW || c.height < minH) {
      c.width = Math.max(c.width, minW);
      c.height = Math.max(c.height, minH);
    }
    return this.hybrid2dTileStageCtx;
  }

  private drawHybrid2dMaskedFrame(
    frame: VideoFrame,
    w: number,
    h: number,
    isPix: boolean,
    needsMacroblockCrop: boolean,
    seq: number,
    hybridMask?: HybridVideoMaskMeta | null,
    present = true
  ): void {
    const canvasChanged = this.hybridCanvasW !== w || this.hybridCanvasH !== h;
    const isKf = canvasChanged || !hybridMask || hybridMask.isKeyframe;
    const fullDirty = Boolean(!isKf && hybridMask && this.isFullGridDirtyMask(w, h, hybridMask));
    const hasSharpTiles = !canvasChanged && this.hybridWatermarks.getSharpCoveragePct() > 0;

    // Direct GPU motion fast-path: when there are no sharp lossless tiles to protect (or full
    // motion / keyframe reset), blit straight to `this.ctx2d` without touching `offscreen2dCanvas`
    // (avoids 14.7MB VRAM<->CPU double-hop on Windows WebView2 during Alt+Tab / dragging, #63).
    if (isKf || fullDirty || !hasSharpTiles) {
      this.hybridCanvasW = w;
      this.hybridCanvasH = h;
      if (isKf) {
        this.hybridDiagKeyframes++;
      } else {
        this.hybridDiagMaskedFrames++;
      }
      if (isKf || fullDirty || !hybridMask) {
        this.hybridWatermarks.onVideoFrame(w, h, seq, true, undefined, null);
      } else {
        this.hybridWatermarks.onVideoFrame(
          w,
          h,
          seq,
          false,
          hybridMask.gridCols > 0 ? hybridMask.gridCols : Math.ceil(w / 64),
          hybridMask.dirtyTileBitmap
        );
      }
      this.offscreen2dDirtyFromMain = true;
      this.last2dFrameW = w;
      this.last2dFrameH = h;
      if (present) {
        const { targetW, targetH } = this.compute2dBackingSize(w, h, isPix);
        if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
          this.canvas.width = targetW;
          this.canvas.height = targetH;
        }
        if (!this.ctx2d) {
          this.ctx2d =
            (this.canvas.getContext("2d", {
              alpha: false,
            } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
            this.canvas.getContext("2d");
        }
        if (this.ctx2d) {
          const unscaledBlit = targetW === w && targetH === h;
          this.ctx2d.imageSmoothingEnabled = !isPix && !unscaledBlit;
          if (!isPix && !unscaledBlit) {
            this.ctx2d.imageSmoothingQuality = this.isAndroid || this.isIos ? "medium" : "high";
          }
          if (needsMacroblockCrop) {
            this.ctx2d.drawImage(
              frame as unknown as CanvasImageSource,
              0,
              0,
              w,
              h,
              0,
              0,
              targetW,
              targetH
            );
          } else {
            this.ctx2d.drawImage(frame as unknown as CanvasImageSource, 0, 0, targetW, targetH);
          }
        }
      } else {
        // Deferring present because tile batches follow in the same rAF: seed offscreen once now.
        const offCtxSeed = this.ensureOffscreen2dSurface(w, h);
        if (offCtxSeed) {
          if (needsMacroblockCrop) {
            offCtxSeed.drawImage(frame as unknown as CanvasImageSource, 0, 0, w, h, 0, 0, w, h);
          } else {
            offCtxSeed.drawImage(frame as unknown as CanvasImageSource, 0, 0, w, h);
          }
          this.offscreen2dHasFrame = true;
          this.offscreen2dDirtyFromMain = false;
        }
      }
      return;
    }

    const offCtx = this.ensureOffscreen2dSurface(w, h);
    if (!offCtx || !this.offscreen2dCanvas) {
      this.tripHybridCircuitBreaker("compositor_error");
      return;
    }
    if (this.offscreen2dDirtyFromMain && this.canvas.width > 0 && this.canvas.height > 0) {
      try {
        offCtx.drawImage(this.canvas, 0, 0, this.canvas.width, this.canvas.height, 0, 0, w, h);
      } catch {
        // ignore transient seed copy failure
      }
      this.offscreen2dDirtyFromMain = false;
    }
    if (hybridMask) {
      const cols = hybridMask.gridCols > 0 ? hybridMask.gridCols : Math.ceil(w / 64);
      const rows = Math.ceil(h / 64);
      const rowBytes = (cols + 7) >>> 3;
      const bm =
        this.hybridWatermarks.applyAndFilterVideoMask(
          w,
          h,
          seq,
          false,
          cols,
          hybridMask.dirtyTileBitmap
        ) ?? hybridMask.dirtyTileBitmap;
      // Direct clipped-rect `drawImage` per horizontal dirty run (no Path2D / A8 clip mask).
      const src = frame as unknown as CanvasImageSource;
      for (let gy = 0; gy < rows; gy++) {
        let runStart = -1;
        for (let gx = 0; gx <= cols; gx++) {
          const byteIdx = gy * rowBytes + (gx >>> 3);
          const dirty =
            gx < cols && byteIdx < bm.byteLength && ((bm[byteIdx] >>> (gx & 7)) & 1) !== 0;
          if (dirty && runStart < 0) {
            runStart = gx;
          } else if (!dirty && runStart >= 0) {
            const x0 = runStart * 64;
            const y0 = gy * 64;
            const rw = Math.min(w - x0, (gx - runStart) * 64);
            const rh = Math.min(h - y0, 64);
            if (rw > 0 && rh > 0) {
              offCtx.drawImage(src, x0, y0, rw, rh, x0, y0, rw, rh);
            }
            runStart = -1;
          }
        }
      }
      this.hybridDiagMaskedFrames++;
    }
    this.offscreen2dHasFrame = true;
    this.offscreen2dDirtyFromMain = false;
    this.last2dFrameW = w;
    this.last2dFrameH = h;

    if (present) {
      const { targetW, targetH } = this.compute2dBackingSize(w, h, isPix);
      if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
        this.canvas.width = targetW;
        this.canvas.height = targetH;
      }
      if (!this.ctx2d) {
        this.ctx2d =
          (this.canvas.getContext("2d", {
            alpha: false,
          } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
          this.canvas.getContext("2d");
      }
      if (this.ctx2d) {
        const unscaledBlit = targetW === w && targetH === h;
        this.ctx2d.imageSmoothingEnabled = !isPix && !unscaledBlit;
        if (!isPix && !unscaledBlit) {
          this.ctx2d.imageSmoothingQuality = this.isAndroid || this.isIos ? "medium" : "high";
        }
        this.ctx2d.drawImage(this.offscreen2dCanvas, 0, 0, targetW, targetH);
      }
    }
  }

  public applyHybridTilePatchBatch(batch: ParsedTilePatchBatch, present = true): boolean {
    if (!this.hybridEnabled) return false;
    const bw = batch.canvasW;
    const bh = batch.canvasH;
    if (bw <= 0 || bh <= 0) {
      return false;
    }
    if (this.hybridCanvasW !== bw || this.hybridCanvasH !== bh) {
      if (!this.preferDirect2dVideo && !this.gl && !this.glFailed) {
        this.initWebGL();
      }
      if (
        !this.preferDirect2dVideo &&
        this.isWebGL2 &&
        this.gl &&
        !this.gl.isContextLost() &&
        this.texture &&
        this.initHybridGlCompositor()
      ) {
        const gl2 = this.gl as unknown as WebGL2RenderingContext;
        gl2.activeTexture(gl2.TEXTURE0);
        gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
        gl2.texImage2D(gl2.TEXTURE_2D, 0, gl2.RGBA, bw, bh, 0, gl2.RGBA, gl2.UNSIGNED_BYTE, null);
        this.texW = bw;
        this.texH = bh;
        gl2.bindFramebuffer(gl2.FRAMEBUFFER, this.hybridFbo);
        gl2.framebufferTexture2D(
          gl2.FRAMEBUFFER,
          gl2.COLOR_ATTACHMENT0,
          gl2.TEXTURE_2D,
          this.texture,
          0
        );
        this.hybridFboBoundW = bw;
        this.hybridFboBoundH = bh;
        gl2.clearColor(0, 0, 0, 1);
        gl2.clear(gl2.COLOR_BUFFER_BIT);
        gl2.bindFramebuffer(gl2.FRAMEBUFFER, null);
        gl2.activeTexture(gl2.TEXTURE0);
        gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
        this.hybridCanvasW = bw;
        this.hybridCanvasH = bh;
        this.hybridWatermarks.onVideoFrame(bw, bh, 0, true, undefined, null);
      } else {
        const offCtx = this.ensureOffscreen2dSurface(bw, bh);
        if (!offCtx || !this.offscreen2dCanvas) {
          return false;
        }
        offCtx.fillStyle = "#000000";
        offCtx.fillRect(0, 0, bw, bh);
        this.offscreen2dHasFrame = true;
        this.offscreen2dDirtyFromMain = false;
        this.last2dFrameW = bw;
        this.last2dFrameH = bh;
        this.hybridCanvasW = bw;
        this.hybridCanvasH = bh;
        this.hybridWatermarks.onVideoFrame(bw, bh, 0, true, undefined, null);
      }
    }
    const useGl2 =
      !this.preferDirect2dVideo &&
      this.isWebGL2 &&
      this.gl &&
      !this.gl.isContextLost() &&
      this.texture &&
      this.texW === bw &&
      this.texH === bh;

    let applied = 0;
    const decodeStartMs =
      typeof performance !== "undefined" ? performance.now() : Date.now();
    if (useGl2) {
      const gl2 = this.gl as unknown as WebGL2RenderingContext;
      if (batch.moveRects.length > 0 && this.hybridFbo && this.hybridVideoStageTex) {
        if (!this.hybridMoveReadFbo) {
          this.hybridMoveReadFbo = gl2.createFramebuffer();
        }
        if (this.hybridMoveReadFbo) {
          if (this.hybridStageW !== bw || this.hybridStageH !== bh) {
            gl2.bindTexture(gl2.TEXTURE_2D, this.hybridVideoStageTex);
            gl2.texImage2D(
              gl2.TEXTURE_2D,
              0,
              gl2.RGBA,
              bw,
              bh,
              0,
              gl2.RGBA,
              gl2.UNSIGNED_BYTE,
              null
            );
            this.hybridStageW = bw;
            this.hybridStageH = bh;
            this.hybridMoveFboBoundW = 0;
            this.hybridMoveFboBoundH = 0;
          }
          gl2.bindFramebuffer(gl2.READ_FRAMEBUFFER, this.hybridFbo);
          if (this.hybridFboBoundW !== bw || this.hybridFboBoundH !== bh) {
            gl2.framebufferTexture2D(
              gl2.READ_FRAMEBUFFER,
              gl2.COLOR_ATTACHMENT0,
              gl2.TEXTURE_2D,
              this.texture,
              0
            );
            this.hybridFboBoundW = bw;
            this.hybridFboBoundH = bh;
          }
          gl2.bindFramebuffer(gl2.DRAW_FRAMEBUFFER, this.hybridMoveReadFbo);
          if (this.hybridMoveFboBoundW !== bw || this.hybridMoveFboBoundH !== bh) {
            gl2.framebufferTexture2D(
              gl2.DRAW_FRAMEBUFFER,
              gl2.COLOR_ATTACHMENT0,
              gl2.TEXTURE_2D,
              this.hybridVideoStageTex,
              0
            );
            this.hybridMoveFboBoundW = bw;
            this.hybridMoveFboBoundH = bh;
          }
          for (const mv of batch.moveRects) {
            if (
              mv.width > 0 &&
              mv.height > 0 &&
              mv.srcX + mv.width <= bw &&
              mv.srcY + mv.height <= bh &&
              mv.dstX + mv.width <= bw &&
              mv.dstY + mv.height <= bh
            ) {
              if (
                !this.hybridWatermarks.shouldApplyMoveRect(
                  bw,
                  bh,
                  mv.dstX,
                  mv.dstY,
                  mv.width,
                  mv.height,
                  batch.refFrameSeq
                )
              ) {
                this.hybridDiagStaleDropped++;
                continue;
              }
              // Copy via staging FBO so overlapping 2D scrolls/drags never corrupt source pixels.
              gl2.blitFramebuffer(
                mv.srcX,
                mv.srcY,
                mv.srcX + mv.width,
                mv.srcY + mv.height,
                mv.srcX,
                mv.srcY,
                mv.srcX + mv.width,
                mv.srcY + mv.height,
                gl2.COLOR_BUFFER_BIT,
                gl2.NEAREST
              );
              gl2.bindFramebuffer(gl2.READ_FRAMEBUFFER, this.hybridMoveReadFbo);
              gl2.bindFramebuffer(gl2.DRAW_FRAMEBUFFER, this.hybridFbo);
              gl2.blitFramebuffer(
                mv.srcX,
                mv.srcY,
                mv.srcX + mv.width,
                mv.srcY + mv.height,
                mv.dstX,
                mv.dstY,
                mv.dstX + mv.width,
                mv.dstY + mv.height,
                gl2.COLOR_BUFFER_BIT,
                gl2.NEAREST
              );
              gl2.bindFramebuffer(gl2.READ_FRAMEBUFFER, this.hybridFbo);
              gl2.bindFramebuffer(gl2.DRAW_FRAMEBUFFER, this.hybridMoveReadFbo);
              applied++;
              this.hybridDiagMoveRects++;
            }
          }
          // Discard temporary staging tile contents so TBDR GPUs (Apple Silicon / mobile)
          // skip flushing hybridVideoStageTex back to unified memory.
          (
            gl2 as WebGL2RenderingContext & {
              invalidateFramebuffer?: (target: number, attachments: number[]) => void;
            }
          ).invalidateFramebuffer?.(gl2.DRAW_FRAMEBUFFER, [gl2.COLOR_ATTACHMENT0]);
          gl2.bindFramebuffer(gl2.READ_FRAMEBUFFER, null);
          gl2.bindFramebuffer(gl2.DRAW_FRAMEBUFFER, null);
          gl2.bindFramebuffer(gl2.FRAMEBUFFER, null);
        }
      }
      gl2.activeTexture(gl2.TEXTURE0);
      gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
      gl2.pixelStorei(gl2.UNPACK_ALIGNMENT, 1);
      const validItems: Array<{ gridX: number; gridY: number; payload: Uint8Array }> = [];
      for (const item of batch.patches) {
        const x0 = item.gridX * 64;
        const y0 = item.gridY * 64;
        if (x0 >= bw || y0 >= bh) continue;
        if (!this.hybridWatermarks.shouldApplyTile(bw, bh, item.gridX, item.gridY, batch.refFrameSeq)) {
          this.hybridDiagStaleDropped++;
          continue;
        }
        validItems.push(item);
      }
      if (validItems.length >= 2) {
        validItems.sort((a, b) => a.gridY - b.gridY || a.gridX - b.gridX);
      }
      const canGpuScissorFill = Boolean(
        this.hybridFbo &&
          typeof gl2.scissor === "function" &&
          typeof gl2.enable === "function" &&
          typeof gl2.disable === "function" &&
          typeof gl2.SCISSOR_TEST === "number"
      );
      const canUnpackRowLength = typeof gl2.UNPACK_ROW_LENGTH === "number";
      let scissorFboActive = false;
      const enterScissorFbo = (): void => {
        if (scissorFboActive || !this.hybridFbo) return;
        gl2.bindFramebuffer(gl2.FRAMEBUFFER, this.hybridFbo);
        if (this.hybridFboBoundW !== bw || this.hybridFboBoundH !== bh) {
          gl2.framebufferTexture2D(
            gl2.FRAMEBUFFER,
            gl2.COLOR_ATTACHMENT0,
            gl2.TEXTURE_2D,
            this.texture,
            0
          );
          this.hybridFboBoundW = bw;
          this.hybridFboBoundH = bh;
        }
        gl2.enable(gl2.SCISSOR_TEST);
        scissorFboActive = true;
      };
      const exitScissorFbo = (): void => {
        if (!scissorFboActive) return;
        gl2.disable(gl2.SCISSOR_TEST);
        gl2.bindFramebuffer(gl2.FRAMEBUFFER, null);
        gl2.activeTexture(gl2.TEXTURE0);
        gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
        scissorFboActive = false;
      };

      try {
      let vi = 0;
      while (vi < validItems.length) {
        if (canGpuScissorFill) {
          const solidFirst = tryParseSolidTileFast(validItems[vi].payload);
          if (solidFirst) {
            const rowY = validItems[vi].gridY;
            const runX0 = validItems[vi].gridX * 64;
            const y0 = rowY * 64;
            const tw0 = Math.min(solidFirst.width, bw - runX0);
            const th0 = Math.min(solidFirst.height, bh - y0);
            if (tw0 > 0 && th0 > 0) {
              let runEndX = runX0 + tw0;
              let runCount = 1;
              while (vi + 1 < validItems.length) {
                const next = validItems[vi + 1];
                if (next.gridY !== rowY || next.gridX * 64 !== runEndX) break;
                const solidNext = tryParseSolidTileFast(next.payload);
                if (!solidNext) break;
                if (
                  solidNext.r !== solidFirst.r ||
                  solidNext.g !== solidFirst.g ||
                  solidNext.b !== solidFirst.b ||
                  solidNext.a !== solidFirst.a
                ) {
                  break;
                }
                const ntw = Math.min(solidNext.width, bw - runEndX);
                const nth = Math.min(solidNext.height, bh - y0);
                if (ntw <= 0 || nth !== th0) break;
                runEndX += ntw;
                runCount++;
                vi++;
              }
              enterScissorFbo();
              gl2.scissor(runX0, y0, runEndX - runX0, th0);
              gl2.clearColor(
                solidFirst.r / 255,
                solidFirst.g / 255,
                solidFirst.b / 255,
                solidFirst.a / 255
              );
              gl2.clear(gl2.COLOR_BUFFER_BIT);
              applied += runCount;
              vi++;
              continue;
            }
          }
        }

        const start = vi;
        const rowY = validItems[start].gridY;
        while (
          validItems[start].payload.byteLength > 0 &&
          (validItems[start].payload[0] & 1) !== 0 &&
          vi + 1 < validItems.length &&
          validItems[vi + 1].payload.byteLength > 0 &&
          (validItems[vi + 1].payload[0] & 1) !== 0 &&
          validItems[vi + 1].gridY === rowY &&
          validItems[vi + 1].gridX === validItems[vi].gridX + 1 &&
          !(canGpuScissorFill && tryParseSolidTileFast(validItems[vi + 1].payload) !== null)
        ) {
          vi++;
        }
        const runLen = vi - start + 1;
        exitScissorFbo();
        if (runLen === 1) {
          const item = validItems[start];
          const decoded = this.ensureHybridDecoder().decode(item.payload);
          if (!decoded) {
            this.tripHybridCircuitBreaker("decode_error");
            return false;
          }
          const x0 = item.gridX * 64;
          const y0 = item.gridY * 64;
          const tw = Math.min(decoded.width, bw - x0);
          const th = Math.min(decoded.height, bh - y0);
          if (tw === decoded.width && th === decoded.height) {
            const upload =
              decoded.rgbaU8 ??
              new Uint8Array(decoded.rgba.buffer, decoded.rgba.byteOffset, tw * th * 4);
            gl2.texSubImage2D(gl2.TEXTURE_2D, 0, x0, y0, tw, th, gl2.RGBA, gl2.UNSIGNED_BYTE, upload);
          } else if (canUnpackRowLength) {
            const upload =
              decoded.rgbaU8 ??
              new Uint8Array(
                decoded.rgba.buffer,
                decoded.rgba.byteOffset,
                decoded.rgba.byteLength
              );
            gl2.pixelStorei(gl2.UNPACK_ROW_LENGTH, decoded.width);
            try {
              gl2.texSubImage2D(gl2.TEXTURE_2D, 0, x0, y0, tw, th, gl2.RGBA, gl2.UNSIGNED_BYTE, upload);
            } finally {
              gl2.pixelStorei(gl2.UNPACK_ROW_LENGTH, 0);
            }
          } else {
            const needed = tw * th * 4;
            if (!this.hybridStripBuf || this.hybridStripBuf.byteLength < needed) {
              this.hybridStripBuf = new Uint8Array(Math.max(needed, bw * 64 * 4));
            }
            const srcU8 =
              decoded.rgbaU8 ??
              new Uint8Array(
                decoded.rgba.buffer,
                decoded.rgba.byteOffset,
                decoded.rgba.byteLength
              );
            for (let r = 0; r < th; r++) {
              const sOff = r * decoded.width * 4;
              this.hybridStripBuf.set(srcU8.subarray(sOff, sOff + tw * 4), r * tw * 4);
            }
            gl2.texSubImage2D(
              gl2.TEXTURE_2D,
              0,
              x0,
              y0,
              tw,
              th,
              gl2.RGBA,
              gl2.UNSIGNED_BYTE,
              this.hybridStripBuf,
              0
            );
          }
          applied++;
        } else {
          const runX0 = validItems[start].gridX * 64;
          const y0 = rowY * 64;
          const th = Math.min(64, bh - y0);
          const runW = Math.min(bw - runX0, runLen * 64);
          const decoder = this.ensureHybridDecoder();
          let stripUploaded = false;
          if (decoder.isWasmAccelerated()) {
            const stripItems: Array<{ localX: number; payload: Uint8Array }> = [];
            for (let k = start; k <= vi; k++) {
              stripItems.push({
                localX: validItems[k].gridX * 64 - runX0,
                payload: validItems[k].payload,
              });
            }
            const stripBytes = decoder.decodeStrip(runW, th, stripItems);
            if (stripBytes && stripBytes.byteLength >= runW * th * 4) {
              gl2.texSubImage2D(
                gl2.TEXTURE_2D,
                0,
                runX0,
                y0,
                runW,
                th,
                gl2.RGBA,
                gl2.UNSIGNED_BYTE,
                stripBytes,
                0
              );
              applied += runLen;
              stripUploaded = true;
            }
          }
          if (!stripUploaded) {
            const maxStripBytes = bw * 64 * 4;
            if (!this.hybridStripBuf || this.hybridStripBuf.byteLength < maxStripBytes) {
              this.hybridStripBuf = new Uint8Array(maxStripBytes);
            }
            const stripStride = runW * 4;
            for (let k = start; k <= vi; k++) {
              const item = validItems[k];
              const decoded = decoder.decode(item.payload);
              if (!decoded) {
                this.tripHybridCircuitBreaker("decode_error");
                return false;
              }
              const localX = item.gridX * 64 - runX0;
              const tw = Math.min(decoded.width, runW - localX);
              const cth = Math.min(decoded.height, th);
              const rowCopyBytes = tw * 4;
              const srcU8 =
                decoded.rgbaU8 ??
                new Uint8Array(
                  decoded.rgba.buffer,
                  decoded.rgba.byteOffset,
                  decoded.rgba.byteLength
                );
              for (let r = 0; r < cth; r++) {
                const sOff = r * decoded.width * 4;
                const dOff = r * stripStride + localX * 4;
                this.hybridStripBuf.set(srcU8.subarray(sOff, sOff + rowCopyBytes), dOff);
              }
              applied++;
            }
            gl2.texSubImage2D(
              gl2.TEXTURE_2D,
              0,
              runX0,
              y0,
              runW,
              th,
              gl2.RGBA,
              gl2.UNSIGNED_BYTE,
              this.hybridStripBuf,
              0
            );
          }
        }
        vi++;
      }
      } finally {
        exitScissorFbo();
      }
      if (applied > 0) {
        return this.recordHybridBatchTiming(decodeStartMs, validItems.length, present);
      }
      return false;
    }

    const offCtx = this.ensureOffscreen2dSurface(bw, bh);
    const offCanvas = this.offscreen2dCanvas;
    if (!offCtx || !offCanvas) return false;
    if (this.offscreen2dDirtyFromMain && this.canvas.width > 0 && this.canvas.height > 0) {
      try {
        offCtx.drawImage(this.canvas, 0, 0, this.canvas.width, this.canvas.height, 0, 0, bw, bh);
      } catch {
        // ignore transient seed copy failure
      }
      this.offscreen2dHasFrame = true;
      this.offscreen2dDirtyFromMain = false;
    }
    for (const mv of batch.moveRects) {
      if (
        mv.width > 0 &&
        mv.height > 0 &&
        mv.srcX + mv.width <= bw &&
        mv.srcY + mv.height <= bh &&
        mv.dstX + mv.width <= bw &&
        mv.dstY + mv.height <= bh
      ) {
        if (
          !this.hybridWatermarks.shouldApplyMoveRect(
            bw,
            bh,
            mv.dstX,
            mv.dstY,
            mv.width,
            mv.height,
            batch.refFrameSeq
          )
        ) {
          this.hybridDiagStaleDropped++;
          continue;
        }
        const overlapsAny =
          mv.srcX < mv.dstX + mv.width &&
          mv.dstX < mv.srcX + mv.width &&
          mv.srcY < mv.dstY + mv.height &&
          mv.dstY < mv.srcY + mv.height;
        if (overlapsAny && typeof document !== "undefined") {
          if (!this.hybrid2dMoveScratchCanvas) {
            this.hybrid2dMoveScratchCanvas = document.createElement("canvas");
            this.hybrid2dMoveScratchCtx = this.hybrid2dMoveScratchCanvas.getContext("2d");
          }
          if (this.hybrid2dMoveScratchCanvas && this.hybrid2dMoveScratchCtx) {
            if (
              this.hybrid2dMoveScratchCanvas.width !== mv.width ||
              this.hybrid2dMoveScratchCanvas.height !== mv.height
            ) {
              this.hybrid2dMoveScratchCanvas.width = mv.width;
              this.hybrid2dMoveScratchCanvas.height = mv.height;
            }
            this.hybrid2dMoveScratchCtx.drawImage(
              offCanvas,
              mv.srcX,
              mv.srcY,
              mv.width,
              mv.height,
              0,
              0,
              mv.width,
              mv.height
            );
            offCtx.drawImage(
              this.hybrid2dMoveScratchCanvas,
              0,
              0,
              mv.width,
              mv.height,
              mv.dstX,
              mv.dstY,
              mv.width,
              mv.height
            );
            applied++;
            this.hybridDiagMoveRects++;
            continue;
          }
        }
        offCtx.drawImage(
          offCanvas,
          mv.srcX,
          mv.srcY,
          mv.width,
          mv.height,
          mv.dstX,
          mv.dstY,
          mv.width,
          mv.height
        );
        applied++;
        this.hybridDiagMoveRects++;
      }
    }
    const valid2d: Array<{ gridX: number; gridY: number; payload: Uint8Array }> = [];
    for (const item of batch.patches) {
      const x0 = item.gridX * 64;
      const y0 = item.gridY * 64;
      if (x0 >= bw || y0 >= bh) continue;
      if (!this.hybridWatermarks.shouldApplyTile(bw, bh, item.gridX, item.gridY, batch.refFrameSeq)) {
        this.hybridDiagStaleDropped++;
        continue;
      }
      valid2d.push(item);
    }
    if (valid2d.length >= 2) {
      valid2d.sort((a, b) => a.gridY - b.gridY || a.gridX - b.gridX);
    }
    const can2dFillRect = typeof offCtx.fillRect === "function";
    let vi2d = 0;
    while (vi2d < valid2d.length) {
      if (can2dFillRect) {
        const solidFirst = tryParseSolidTileFast(valid2d[vi2d].payload);
        if (solidFirst) {
          const rowY = valid2d[vi2d].gridY;
          const runX0 = valid2d[vi2d].gridX * 64;
          const y0 = rowY * 64;
          const tw0 = Math.min(solidFirst.width, bw - runX0);
          const th0 = Math.min(solidFirst.height, bh - y0);
          if (tw0 > 0 && th0 > 0) {
            let runEndX = runX0 + tw0;
            let runCount = 1;
            while (vi2d + 1 < valid2d.length) {
              const next = valid2d[vi2d + 1];
              if (next.gridY !== rowY || next.gridX * 64 !== runEndX) break;
              const solidNext = tryParseSolidTileFast(next.payload);
              if (!solidNext) break;
              if (
                solidNext.r !== solidFirst.r ||
                solidNext.g !== solidFirst.g ||
                solidNext.b !== solidFirst.b ||
                solidNext.a !== solidFirst.a
              ) {
                break;
              }
              const ntw = Math.min(solidNext.width, bw - runEndX);
              const nth = Math.min(solidNext.height, bh - y0);
              if (ntw <= 0 || nth !== th0) break;
              runEndX += ntw;
              runCount++;
              vi2d++;
            }
            offCtx.fillStyle =
              solidFirst.a === 255
                ? `rgb(${solidFirst.r},${solidFirst.g},${solidFirst.b})`
                : `rgba(${solidFirst.r},${solidFirst.g},${solidFirst.b},${solidFirst.a / 255})`;
            offCtx.fillRect(runX0, y0, runEndX - runX0, th0);
            applied += runCount;
            vi2d++;
            continue;
          }
        }
      }
      const start = vi2d;
      const rowY = valid2d[start].gridY;
      while (
        valid2d[start].payload.byteLength > 0 &&
        (valid2d[start].payload[0] & 1) !== 0 &&
        vi2d + 1 < valid2d.length &&
        valid2d[vi2d + 1].payload.byteLength > 0 &&
        (valid2d[vi2d + 1].payload[0] & 1) !== 0 &&
        valid2d[vi2d + 1].gridY === rowY &&
        valid2d[vi2d + 1].gridX === valid2d[vi2d].gridX + 1 &&
        !(can2dFillRect && tryParseSolidTileFast(valid2d[vi2d + 1].payload) !== null)
      ) {
        vi2d++;
      }
      const runLen = vi2d - start + 1;
      if (runLen === 1) {
        const item = valid2d[start];
        const decoded = this.ensureHybridDecoder().decode(item.payload);
        if (!decoded) {
          this.tripHybridCircuitBreaker("decode_error");
          return false;
        }
        const x0 = item.gridX * 64;
        const y0 = item.gridY * 64;
        if (
          !this.hybrid2dPatchImageData ||
          this.hybrid2dPatchImageData.width !== decoded.width ||
          this.hybrid2dPatchImageData.height !== decoded.height
        ) {
          this.hybrid2dPatchImageData = offCtx.createImageData(decoded.width, decoded.height);
        }
        this.hybrid2dPatchImageData.data.set(decoded.rgba);
        const tw = Math.min(decoded.width, bw - x0);
        const th = Math.min(decoded.height, bh - y0);
        const stageCtx = this.ensureHybrid2dTileStage(tw, th);
        if (stageCtx && this.hybrid2dTileStageCanvas) {
          stageCtx.putImageData(this.hybrid2dPatchImageData, 0, 0, 0, 0, tw, th);
          offCtx.drawImage(this.hybrid2dTileStageCanvas, 0, 0, tw, th, x0, y0, tw, th);
        } else {
          offCtx.putImageData(this.hybrid2dPatchImageData, x0, y0, 0, 0, tw, th);
        }
        applied++;
      } else {
        const runX0 = valid2d[start].gridX * 64;
        const y0 = rowY * 64;
        const th = Math.min(64, bh - y0);
        const runW = Math.min(bw - runX0, runLen * 64);
        const decoder2d = this.ensureHybridDecoder();
        let stripFilled = false;
        let tightWasmImg: ImageData | null = null;
        if (decoder2d.isWasmAccelerated()) {
          const stripItems: Array<{ localX: number; payload: Uint8Array }> = [];
          for (let k = start; k <= vi2d; k++) {
            stripItems.push({
              localX: valid2d[k].gridX * 64 - runX0,
              payload: valid2d[k].payload,
            });
          }
          const stripBytes = decoder2d.decodeStrip(runW, th, stripItems);
          if (stripBytes && stripBytes.byteLength >= runW * th * 4) {
            if (typeof ImageData === "function" && stripBytes.buffer instanceof ArrayBuffer) {
              tightWasmImg = new ImageData(
                new Uint8ClampedArray(stripBytes.buffer, stripBytes.byteOffset, runW * th * 4),
                runW,
                th
              );
            } else {
              if (
                !this.hybrid2dStripImageData ||
                this.hybrid2dStripImageData.width !== bw ||
                this.hybrid2dStripImageData.height !== 64
              ) {
                this.hybrid2dStripImageData = offCtx.createImageData(bw, 64);
              }
              const stripData = this.hybrid2dStripImageData.data;
              const stripStride = bw * 4;
              if (runW === bw) {
                stripData.set(stripBytes.subarray(0, runW * th * 4), 0);
              } else {
                const rowBytes = runW * 4;
                for (let r = 0; r < th; r++) {
                  const sOff = r * rowBytes;
                  stripData.set(stripBytes.subarray(sOff, sOff + rowBytes), r * stripStride);
                }
              }
            }
            applied += runLen;
            stripFilled = true;
          }
        }
        if (tightWasmImg) {
          const stageCtx = this.ensureHybrid2dTileStage(runW, th);
          if (stageCtx && this.hybrid2dTileStageCanvas) {
            stageCtx.putImageData(tightWasmImg, 0, 0);
            offCtx.drawImage(this.hybrid2dTileStageCanvas, 0, 0, runW, th, runX0, y0, runW, th);
          } else {
            offCtx.putImageData(tightWasmImg, runX0, y0);
          }
          vi2d++;
          continue;
        }
        if (!stripFilled) {
          if (
            !this.hybrid2dStripImageData ||
            this.hybrid2dStripImageData.width !== bw ||
            this.hybrid2dStripImageData.height !== 64
          ) {
            this.hybrid2dStripImageData = offCtx.createImageData(bw, 64);
          }
          const stripData = this.hybrid2dStripImageData.data;
          const stripStride = bw * 4;
          for (let k = start; k <= vi2d; k++) {
            const item = valid2d[k];
            const decoded = decoder2d.decode(item.payload);
            if (!decoded) {
              this.tripHybridCircuitBreaker("decode_error");
              return false;
            }
            const localX = item.gridX * 64 - runX0;
            const tw = Math.min(decoded.width, runW - localX);
            const cth = Math.min(decoded.height, th);
            const rowCopyBytes = tw * 4;
            for (let r = 0; r < cth; r++) {
              const sOff = r * decoded.width * 4;
              const dOff = r * stripStride + localX * 4;
              stripData.set(decoded.rgba.subarray(sOff, sOff + rowCopyBytes), dOff);
            }
            applied++;
          }
        }
        const stageCtx = this.ensureHybrid2dTileStage(runW, th);
        if (stageCtx && this.hybrid2dTileStageCanvas && this.hybrid2dStripImageData) {
          stageCtx.putImageData(this.hybrid2dStripImageData, 0, 0, 0, 0, runW, th);
          offCtx.drawImage(this.hybrid2dTileStageCanvas, 0, 0, runW, th, runX0, y0, runW, th);
        } else if (this.hybrid2dStripImageData) {
          offCtx.putImageData(this.hybrid2dStripImageData, runX0, y0, 0, 0, runW, th);
        }
      }
      vi2d++;
    }
    if (applied > 0) {
      return this.recordHybridBatchTiming(decodeStartMs, valid2d.length, present);
    }
    return false;
  }

  public presentAndRetainVideoFrame(
    frame: VideoFrame,
    sharpen = true,
    visibleW?: number,
    visibleH?: number,
    seq?: number,
    hybridMask?: HybridVideoMaskMeta | null,
    present = true
  ) {
    try {
      this.renderVideoFrame(frame, sharpen, visibleW, visibleH, seq, hybridMask, present);
    } finally {
      try {
        frame.close();
      } catch {
        // ignore
      }
    }
  }

  /**
   * Zero-copy GPU texture upload for a hardware-decoded WebCodecs `VideoFrame`.
   * Caller retains ownership unless invoked via `presentAndRetainVideoFrame`.
   */
  public renderVideoFrame(
    frame: VideoFrame,
    sharpen = true,
    visibleW?: number,
    visibleH?: number,
    seq = 0,
    hybridMask?: HybridVideoMaskMeta | null,
    present = true
  ) {
    this.lastRenderWasDualYuv444 = false;
    const rawW = frame.displayWidth || frame.codedWidth;
    const rawH = frame.displayHeight || frame.codedHeight;
    if (rawW <= 0 || rawH <= 0) return;
    const cropW =
      visibleW && visibleW > 0 && visibleW < rawW && rawW - visibleW <= 32
        ? visibleW
        : rawW;
    const cropH =
      visibleH && visibleH > 0 && visibleH < rawH && rawH - visibleH <= 32
        ? visibleH
        : rawH;
    const needsMacroblockCrop = cropW < rawW || cropH < rawH;
    const w = cropW;
    const h = cropH;

    // Blit ~14fps live minimap BEFORE `VideoFrame.close()` so it works even with `preserveDrawingBuffer: false`!
    this.blitMinimapFromSource(frame as unknown as CanvasImageSource, w, h);

    const isPix = this.resolveIsPixelated();
    if (
      !this.preferDirect2dVideo &&
      this.gl &&
      !this.gl.isContextLost() &&
      (!this.program || !this.texture)
    ) {
      this.initWebGL();
    }

    if (
      this.preferDirect2dVideo ||
      !this.gl ||
      this.gl.isContextLost() ||
      !this.program ||
      !this.texture
    ) {
      if (this.hybridEnabled) {
        this.drawHybrid2dMaskedFrame(
          frame,
          w,
          h,
          isPix,
          needsMacroblockCrop,
          seq,
          hybridMask,
          present
        );
        return;
      }
      this.last2dFrameW = w;
      this.last2dFrameH = h;
      const { targetW, targetH } = this.compute2dBackingSize(w, h, isPix);
      if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
        this.canvas.width = targetW;
        this.canvas.height = targetH;
      }
      if (!this.ctx2d) {
        this.ctx2d =
          (this.canvas.getContext("2d", {
            alpha: false,
          } as CanvasRenderingContext2DSettings) as CanvasRenderingContext2D | null) ??
          this.canvas.getContext("2d");
      }
      if (this.ctx2d) {
        this.ctx2d.imageSmoothingEnabled = !isPix;
        if (!isPix) {
          this.ctx2d.imageSmoothingQuality =
            this.isAndroid || this.isIos ? "medium" : "high";
        }
        if (needsMacroblockCrop) {
          this.ctx2d.drawImage(
            frame as unknown as CanvasImageSource,
            0,
            0,
            w,
            h,
            0,
            0,
            targetW,
            targetH
          );
        } else {
          this.ctx2d.drawImage(frame as unknown as CanvasImageSource, 0, 0, targetW, targetH);
        }
      }
      if (!this.isAndroid && !this.isIos) {
        const dimsChanged =
          !this.offscreen2dCanvas ||
          this.offscreen2dCanvas.width !== w ||
          this.offscreen2dCanvas.height !== h;
        if (targetW === w && targetH === h) {
          if (dimsChanged) {
            this.offscreen2dHasFrame = false;
          }
          this.offscreen2dDirtyFromMain = true;
        } else if (dimsChanged || !this.offscreen2dHasFrame) {
          const offCtx = this.ensureOffscreen2dSurface(w, h);
          if (offCtx) {
            try {
              if (needsMacroblockCrop) {
                offCtx.drawImage(frame as unknown as CanvasImageSource, 0, 0, w, h, 0, 0, w, h);
              } else {
                offCtx.drawImage(frame as unknown as CanvasImageSource, 0, 0, w, h);
              }
              this.offscreen2dHasFrame = true;
              this.offscreen2dDirtyFromMain = false;
            } catch {
              // ignore transient offscreen copy failure
            }
          }
        } else {
          this.offscreen2dDirtyFromMain = true;
        }
      }
      return;
    }

    const gl = this.gl;
    this.syncWebGLFilter(isPix);

    const { targetW, targetH } = this.computeWebGLBackingViewport(w, h, isPix);
    if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
      this.canvas.width = targetW;
      this.canvas.height = targetH;
    }

    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    let uploadSource: TexImageSource = frame as unknown as TexImageSource;
    if (this.webglVideoFrameUnsupported || needsMacroblockCrop) {
      if (!this.offscreen2dCanvas) {
        this.offscreen2dCanvas = document.createElement("canvas");
        this.offscreen2dCtx = this.offscreen2dCanvas.getContext("2d", { alpha: false });
      }
      if (this.offscreen2dCanvas.width !== w || this.offscreen2dCanvas.height !== h) {
        this.offscreen2dCanvas.width = w;
        this.offscreen2dCanvas.height = h;
      }
      if (this.offscreen2dCtx) {
        if (needsMacroblockCrop) {
          this.offscreen2dCtx.drawImage(
            frame as unknown as CanvasImageSource,
            0,
            0,
            w,
            h,
            0,
            0,
            w,
            h
          );
        } else {
          this.offscreen2dCtx.drawImage(frame as unknown as CanvasImageSource, 0, 0, w, h);
        }
        uploadSource = this.offscreen2dCanvas;
      }
    }
    if (this.hybridEnabled && this.isWebGL2 && this.initHybridGlCompositor()) {
      const gl2 = this.gl as unknown as WebGL2RenderingContext;
      const canvasChanged =
        this.hybridCanvasW !== w ||
        this.hybridCanvasH !== h ||
        this.texW !== w ||
        this.texH !== h;
      const isKf = canvasChanged || !hybridMask || hybridMask.isKeyframe;
      const fullDirty = Boolean(!isKf && hybridMask && this.isFullGridDirtyMask(w, h, hybridMask));
      const fullBlit = isKf || fullDirty;

      if (this.texW !== w || this.texH !== h) {
        gl2.bindTexture(gl2.TEXTURE_2D, this.texture);
        gl2.texImage2D(gl2.TEXTURE_2D, 0, gl2.RGBA, w, h, 0, gl2.RGBA, gl2.UNSIGNED_BYTE, null);
        this.texW = w;
        this.texH = h;
        this.hybridFboBoundW = 0;
        this.hybridFboBoundH = 0;
      }
      gl2.activeTexture(gl2.TEXTURE0);
      gl2.bindTexture(gl2.TEXTURE_2D, this.hybridVideoStageTex);
      try {
        if (this.hybridStageW === w && this.hybridStageH === h) {
          gl2.texSubImage2D(gl2.TEXTURE_2D, 0, 0, 0, gl2.RGBA, gl2.UNSIGNED_BYTE, uploadSource);
        } else {
          gl2.texImage2D(gl2.TEXTURE_2D, 0, gl2.RGBA, gl2.RGBA, gl2.UNSIGNED_BYTE, uploadSource);
          this.hybridStageW = w;
          this.hybridStageH = h;
          this.hybridMoveFboBoundW = 0;
          this.hybridMoveFboBoundH = 0;
        }
      } catch {
        this.tripHybridCircuitBreaker("compositor_error");
        this.drawWebGLQuad(gl, w, h, isPix, sharpen);
        return;
      }

      let skipMaskedFbo = false;
      if (!fullBlit && hybridMask) {
        const cols = hybridMask.gridCols > 0 ? hybridMask.gridCols : Math.ceil(w / 64);
        const colsBytes = (cols + 7) >>> 3;
        const rows = Math.ceil(h / 64);
        const filteredMask = this.hybridWatermarks.applyAndFilterVideoMask(
          w,
          h,
          seq,
          false,
          cols,
          hybridMask.dirtyTileBitmap
        );
        const effectiveMask = filteredMask ?? hybridMask.dirtyTileBitmap;
        if (colsBytes * rows <= effectiveMask.byteLength) {
          const maskSlice = effectiveMask.subarray(0, colsBytes * rows);
          let anyDirty = false;
          for (let mi = 0; mi < maskSlice.byteLength; mi++) {
            if (maskSlice[mi] !== 0) {
              anyDirty = true;
              break;
            }
          }
          if (!anyDirty) {
            skipMaskedFbo = true;
          } else {
            gl2.activeTexture(gl2.TEXTURE1);
            gl2.bindTexture(gl2.TEXTURE_2D, this.hybridMaskTex);
            gl2.pixelStorei(gl2.UNPACK_ALIGNMENT, 1);
            if (this.hybridMaskColsBytes !== colsBytes || this.hybridMaskRows !== rows) {
              gl2.texImage2D(
                gl2.TEXTURE_2D,
                0,
                gl2.R8UI,
                colsBytes,
                rows,
                0,
                gl2.RED_INTEGER,
                gl2.UNSIGNED_BYTE,
                maskSlice
              );
              this.hybridMaskColsBytes = colsBytes;
              this.hybridMaskRows = rows;
            } else {
              gl2.texSubImage2D(
                gl2.TEXTURE_2D,
                0,
                0,
                0,
                colsBytes,
                rows,
                gl2.RED_INTEGER,
                gl2.UNSIGNED_BYTE,
                maskSlice
              );
            }
          }
        }
      } else {
        this.hybridWatermarks.onVideoFrame(w, h, seq, true, hybridMask?.gridCols, null);
      }

      if (!skipMaskedFbo) {
        gl2.bindFramebuffer(gl2.FRAMEBUFFER, this.hybridFbo);
        if (this.hybridFboBoundW !== w || this.hybridFboBoundH !== h) {
          gl2.framebufferTexture2D(
            gl2.FRAMEBUFFER,
            gl2.COLOR_ATTACHMENT0,
            gl2.TEXTURE_2D,
            this.texture,
            0
          );
          if (gl2.checkFramebufferStatus(gl2.FRAMEBUFFER) !== gl2.FRAMEBUFFER_COMPLETE) {
            gl2.bindFramebuffer(gl2.FRAMEBUFFER, null);
            this.tripHybridCircuitBreaker("compositor_error");
            return;
          }
          this.hybridFboBoundW = w;
          this.hybridFboBoundH = h;
        }
        gl2.viewport(0, 0, w, h);
        gl2.useProgram(this.hybridMaskProgram);
        gl2.activeTexture(gl2.TEXTURE0);
        gl2.bindTexture(gl2.TEXTURE_2D, this.hybridVideoStageTex);
        gl2.uniform1i(this.hybridMaskVideoLoc, 0);
        gl2.activeTexture(gl2.TEXTURE1);
        gl2.bindTexture(gl2.TEXTURE_2D, this.hybridMaskTex);
        gl2.uniform1i(this.hybridMaskTexLoc, 1);
        gl2.uniform2ui(this.hybridMaskScreenPxLoc, w, h);
        gl2.uniform1ui(this.hybridMaskIsKfLoc, fullBlit ? 1 : 0);
        if (this.vbo) {
          gl2.bindBuffer(gl2.ARRAY_BUFFER, this.vbo);
          gl2.enableVertexAttribArray(0);
          gl2.vertexAttribPointer(0, 2, gl2.FLOAT, false, 0, 0);
        }
        gl2.drawArrays(gl2.TRIANGLE_STRIP, 0, 4);
        gl2.bindFramebuffer(gl2.FRAMEBUFFER, null);
      }
      gl2.activeTexture(gl2.TEXTURE0);
      gl2.bindTexture(gl2.TEXTURE_2D, this.texture);

      this.hybridCanvasW = w;
      this.hybridCanvasH = h;
      if (isKf) {
        this.hybridDiagKeyframes++;
      } else {
        this.hybridDiagMaskedFrames++;
      }
      if (present) {
        this.drawWebGLQuad(gl, w, h, isPix, sharpen);
      }
      return;
    }

    try {
      if (this.texW === w && this.texH === h) {
        gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, uploadSource);
      } else {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, uploadSource);
        this.texW = w;
        this.texH = h;
        this.hybridFboBoundW = 0;
        this.hybridFboBoundH = 0;
      }
    } catch {
      // WebKitGTK 2.42–2.46 WebGL1 may reject VideoFrame directly in texImage2D:
      // fall back permanently to an offscreen 2D staging canvas uploaded to WebGL!
      this.webglVideoFrameUnsupported = true;
      if (!this.offscreen2dCanvas) {
        this.offscreen2dCanvas = document.createElement("canvas");
        this.offscreen2dCtx = this.offscreen2dCanvas.getContext("2d", { alpha: false });
      }
      if (this.offscreen2dCanvas.width !== w || this.offscreen2dCanvas.height !== h) {
        this.offscreen2dCanvas.width = w;
        this.offscreen2dCanvas.height = h;
      }
      if (this.offscreen2dCtx) {
        this.offscreen2dCtx.drawImage(frame as unknown as CanvasImageSource, 0, 0, w, h);
        gl.texImage2D(
          gl.TEXTURE_2D,
          0,
          gl.RGBA,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          this.offscreen2dCanvas
        );
        this.texW = w;
        this.texH = h;
      }
    }

    this.drawWebGLQuad(gl, w, h, isPix, sharpen);
  }

  private createNearestGlTexture(gl: WebGLRenderingContext): WebGLTexture | null {
    const tex = gl.createTexture();
    if (!tex) return null;
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return tex;
  }

  private initDualYuv444WebGL(): boolean {
    if (this.yuvProgram) return true;
    if (this.yuvFailed || !this.gl || this.gl.isContextLost()) return false;
    const gl = this.gl;

    const vsSrc = `
      attribute vec2 aPos;
      varying vec2 vUv;
      void main() {
        vUv = vec2(aPos.x * 0.5 + 0.5, 0.5 - aPos.y * 0.5);
        gl_Position = vec4(aPos, 0.0, 1.0);
      }
    `;
    const fsSrc = `
      #ifdef GL_FRAGMENT_PRECISION_HIGH
      precision highp float;
      #else
      precision mediump float;
      #endif
      uniform sampler2D uMainY;
      uniform sampler2D uMainUV;
      uniform sampler2D uMainV;
      uniform sampler2D uAuxY;
      uniform sampler2D uAuxUV;
      uniform sampler2D uAuxV;
      uniform vec2 uYuvSize;
      uniform vec4 uChromaMode;
      varying vec2 vUv;

      vec2 readChroma(sampler2D texUV, sampler2D texV, float mode, vec2 uv) {
        vec4 s = texture2D(texUV, uv);
        if (mode < 0.5) {
          return s.rg;
        } else if (mode < 1.5) {
          return vec2(s.r, s.a);
        } else if (mode < 2.5) {
          return uChromaMode.z > 0.5 ? vec2(s.g, s.r) : vec2(s.a, s.r);
        }
        return vec2(s.r, texture2D(texV, uv).r);
      }

      vec3 bt709ToRgb(float yNorm, float uNorm, float vNorm) {
        float c = yNorm * 255.0 - 16.0;
        float d = uNorm * 255.0 - 128.0;
        float e = vNorm * 255.0 - 128.0;
        vec3 rgb = vec3(
          1.164383 * c + 1.792740 * e,
          1.164383 * c - 0.213242 * d - 0.532913 * e,
          1.164383 * c + 2.112396 * d
        ) / 255.0;
        return clamp(rgb, 0.0, 1.0);
      }

      vec3 sampleYuv444AtPixel(vec2 pxCoord) {
        vec2 p = clamp(pxCoord, vec2(0.0), uYuvSize - vec2(1.0));
        vec2 yUv = (p + vec2(0.5)) / uYuvSize;
        float luma = texture2D(uMainY, yUv).r;

        vec2 halfSize = max(vec2(1.0), floor(uYuvSize * 0.5));
        vec2 blk = floor(p * 0.5);
        vec2 cUv = (blk + vec2(0.5)) / halfSize;

        vec2 uv;
        if (uChromaMode.y < -0.5) {
          uv = readChroma(uMainUV, uMainV, uChromaMode.x, cUv);
        } else {
          bool xOdd = mod(p.x, 2.0) >= 0.5;
          bool yOdd = mod(p.y, 2.0) >= 0.5;
          if (xOdd) {
            float u = texture2D(uAuxY, vec2((blk.x + 0.5) / uYuvSize.x, yUv.y)).r;
            float v = texture2D(uAuxY, vec2((halfSize.x + blk.x + 0.5) / uYuvSize.x, yUv.y)).r;
            uv = vec2(u, v);
          } else if (yOdd) {
            uv = readChroma(uAuxUV, uAuxV, uChromaMode.y, cUv);
          } else {
            uv = readChroma(uMainUV, uMainV, uChromaMode.x, cUv);
          }
        }
        return bt709ToRgb(luma, uv.x, uv.y);
      }

      void main() {
        if (uChromaMode.w > 0.5) {
          gl_FragColor = vec4(sampleYuv444AtPixel(floor(vUv * uYuvSize)), 1.0);
          return;
        }
        vec2 pos = vUv * uYuvSize - vec2(0.5);
        vec2 base = floor(pos);
        vec2 f = clamp(pos - base, vec2(0.0), vec2(1.0));
        vec3 c00 = sampleYuv444AtPixel(base);
        vec3 c10 = sampleYuv444AtPixel(base + vec2(1.0, 0.0));
        vec3 c01 = sampleYuv444AtPixel(base + vec2(0.0, 1.0));
        vec3 c11 = sampleYuv444AtPixel(base + vec2(1.0, 1.0));
        vec3 c = mix(mix(c00, c10, f.x), mix(c01, c11, f.x), f.y);
        gl_FragColor = vec4(c, 1.0);
      }
    `;

    const compile = (type: number, src: string): WebGLShader | null => {
      const sh = gl.createShader(type);
      if (!sh) return null;
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        gl.deleteShader(sh);
        return null;
      }
      return sh;
    };

    const vs = compile(gl.VERTEX_SHADER, vsSrc);
    const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
    if (!vs || !fs) {
      this.yuvFailed = true;
      return false;
    }

    const prog = gl.createProgram();
    if (!prog) {
      gl.deleteShader(vs);
      gl.deleteShader(fs);
      this.yuvFailed = true;
      return false;
    }
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.bindAttribLocation(prog, 0, "aPos");
    gl.linkProgram(prog);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      gl.deleteProgram(prog);
      this.yuvFailed = true;
      return false;
    }

    this.yuvMainYTex = this.createNearestGlTexture(gl);
    this.yuvMainUvTex = this.createNearestGlTexture(gl);
    this.yuvMainVTex = this.createNearestGlTexture(gl);
    this.yuvAuxYTex = this.createNearestGlTexture(gl);
    this.yuvAuxUvTex = this.createNearestGlTexture(gl);
    this.yuvAuxVTex = this.createNearestGlTexture(gl);
    if (
      !this.yuvMainYTex ||
      !this.yuvMainUvTex ||
      !this.yuvMainVTex ||
      !this.yuvAuxYTex ||
      !this.yuvAuxUvTex ||
      !this.yuvAuxVTex
    ) {
      gl.deleteProgram(prog);
      this.yuvFailed = true;
      return false;
    }

    this.yuvProgram = prog;
    this.yuvMainYLoc = gl.getUniformLocation(prog, "uMainY");
    this.yuvMainUvLoc = gl.getUniformLocation(prog, "uMainUV");
    this.yuvMainVLoc = gl.getUniformLocation(prog, "uMainV");
    this.yuvAuxYLoc = gl.getUniformLocation(prog, "uAuxY");
    this.yuvAuxUvLoc = gl.getUniformLocation(prog, "uAuxUV");
    this.yuvAuxVLoc = gl.getUniformLocation(prog, "uAuxV");
    this.yuvSizeLoc = gl.getUniformLocation(prog, "uYuvSize");
    this.yuvChromaModeLoc = gl.getUniformLocation(prog, "uChromaMode");
    gl.activeTexture(gl.TEXTURE0);
    return true;
  }

  private resolveGlChromaMode(frame: Yuv420PlanarFrame | null): number {
    if (!frame) return -1;
    if (!frame.uvInterleaved) return 3;
    if (frame.vuOrder) return 2;
    return this.isWebGL2 ? 0 : 1;
  }

  private compactPlaneBytes(
    src: Uint8Array,
    stride: number,
    rowBytes: number,
    rows: number
  ): Uint8Array {
    const needed = rowBytes * rows;
    if (stride === rowBytes && src.byteLength >= needed) {
      return src.byteLength === needed ? src : src.subarray(0, needed);
    }
    if (!this.yuvWebglRowScratch || this.yuvWebglRowScratch.byteLength < needed) {
      this.yuvWebglRowScratch = new Uint8Array(needed);
    }
    const dst = this.yuvWebglRowScratch;
    for (let r = 0; r < rows; r++) {
      const sOff = r * stride;
      dst.set(src.subarray(sOff, sOff + rowBytes), r * rowBytes);
    }
    return dst.subarray(0, needed);
  }

  private uploadPlanarGlTex(
    gl: WebGLRenderingContext,
    tex: WebGLTexture,
    unit: number,
    internalFmt: number,
    fmt: number,
    width: number,
    height: number,
    bytes: Uint8Array,
    reallocate: boolean
  ): void {
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, tex);
    if (reallocate) {
      gl.texImage2D(gl.TEXTURE_2D, 0, internalFmt, width, height, 0, fmt, gl.UNSIGNED_BYTE, bytes);
    } else {
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, width, height, fmt, gl.UNSIGNED_BYTE, bytes);
    }
  }

  private drawDualYuv444WebGLQuad(
    gl: WebGLRenderingContext,
    w: number,
    h: number,
    isPix: boolean,
    mainMode: number,
    auxMode: number
  ): void {
    const { targetW, targetH, vx, vy, vw, vh } = this.glLayout;
    if (vx > 0 || vy > 0) {
      gl.viewport(0, 0, targetW, targetH);
      gl.clearColor(0.02, 0.02, 0.025, 1.0);
      gl.clear(gl.COLOR_BUFFER_BIT);
    }
    const safeVw = Math.max(1, vw);
    const safeVh = Math.max(1, vh);
    gl.viewport(vx, vy, safeVw, safeVh);
    gl.useProgram(this.yuvProgram);

    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.yuvMainYTex);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, this.yuvMainUvTex);
    gl.activeTexture(gl.TEXTURE2);
    gl.bindTexture(gl.TEXTURE_2D, this.yuvMainVTex);
    gl.activeTexture(gl.TEXTURE3);
    gl.bindTexture(gl.TEXTURE_2D, this.yuvAuxYTex);
    gl.activeTexture(gl.TEXTURE4);
    gl.bindTexture(gl.TEXTURE_2D, this.yuvAuxUvTex);
    gl.activeTexture(gl.TEXTURE5);
    gl.bindTexture(gl.TEXTURE_2D, this.yuvAuxVTex);
    gl.activeTexture(gl.TEXTURE0);

    gl.uniform1i(this.yuvMainYLoc, 0);
    gl.uniform1i(this.yuvMainUvLoc, 1);
    gl.uniform1i(this.yuvMainVLoc, 2);
    gl.uniform1i(this.yuvAuxYLoc, 3);
    gl.uniform1i(this.yuvAuxUvLoc, 4);
    gl.uniform1i(this.yuvAuxVLoc, 5);
    gl.uniform2f(this.yuvSizeLoc, w, h);

    const isNativeOneToOne =
      isPix || (Math.abs(vw - w) <= 2 && Math.abs(vh - h) <= 2);
    gl.uniform4f(
      this.yuvChromaModeLoc,
      mainMode,
      auxMode,
      this.isWebGL2 ? 1.0 : 0.0,
      isNativeOneToOne ? 1.0 : 0.0
    );

    if (this.vbo) {
      gl.bindBuffer(gl.ARRAY_BUFFER, this.vbo);
      gl.enableVertexAttribArray(0);
      gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    }
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  private redrawResidentDualYuv444WebGL(): void {
    if (!this.gl || this.gl.isContextLost() || !this.yuvProgram) return;
    const w = this.yuvTexW;
    const h = this.yuvTexH;
    if (w <= 0 || h <= 0) return;

    const gl = this.gl;
    const isPix = this.resolveIsPixelated();
    const { targetW, targetH } = this.computeWebGLBackingViewport(w, h, isPix);
    if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
      this.canvas.width = targetW;
      this.canvas.height = targetH;
    }
    this.drawDualYuv444WebGLQuad(
      gl,
      w,
      h,
      isPix,
      this.lastDualChromaMode[0],
      this.lastDualChromaMode[1]
    );
  }

  /**
   * Renders paired Main + Aux planar YUV444 frames via single-pass WebGL2 (`R8`/`RG8`) or
   * WebGL1 (`LUMINANCE`/`LUMINANCE_ALPHA`) BT.709 Video-Range shader, falling back cleanly to
   * CPU `ImageData` `putImageData` (`reconstructYuv444RgbaCpu`) whenever WebGL is unavailable
   * or `preferDirect2dVideo` is enabled (Windows WebView2 / Android / iOS).
   */
  public renderDualYuv444(planes: DualYuv444Planes, sharpen = true): void {
    this.releaseHeldVideoFrame();
    const w = planes.width & ~1;
    const h = planes.height & ~1;
    if (w < 2 || h < 2) return;

    const isPix = this.resolveIsPixelated();
    if (
      !this.preferDirect2dVideo &&
      this.gl &&
      !this.gl.isContextLost() &&
      (!this.program || !this.texture)
    ) {
      this.initWebGL();
    }

    if (
      !this.preferDirect2dVideo &&
      this.gl &&
      !this.gl.isContextLost() &&
      !this.yuvFailed &&
      this.initDualYuv444WebGL()
    ) {
      const gl = this.gl;
      const hw = w >>> 1;
      const hh = h >>> 1;
      const mainMode = this.resolveGlChromaMode(planes.main);
      const auxMode = this.resolveGlChromaMode(planes.aux);
      const reallocMain = this.yuvTexW !== w || this.yuvTexH !== h || this.yuvMainAllocatedMode !== mainMode;
      const reallocAux = this.yuvTexW !== w || this.yuvTexH !== h || this.yuvAuxAllocatedMode !== auxMode;

      const gl2 = this.isWebGL2 ? (gl as unknown as WebGL2RenderingContext) : null;
      const oneChInt = gl2 ? gl2.R8 : gl.LUMINANCE;
      const oneChFmt = gl2 ? gl2.RED : gl.LUMINANCE;
      const twoChInt = gl2 ? gl2.RG8 : gl.LUMINANCE_ALPHA;
      const twoChFmt = gl2 ? gl2.RG : gl.LUMINANCE_ALPHA;

      const { targetW, targetH } = this.computeWebGLBackingViewport(w, h, isPix);
      if (this.canvas.width !== targetW || this.canvas.height !== targetH) {
        this.canvas.width = targetW;
        this.canvas.height = targetH;
      }

      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      const mainYBytes = this.compactPlaneBytes(planes.main.y, planes.main.yStride, w, h);
      this.uploadPlanarGlTex(gl, this.yuvMainYTex!, 0, oneChInt, oneChFmt, w, h, mainYBytes, reallocMain);

      if (planes.main.uvInterleaved) {
        const mainUvBytes = this.compactPlaneBytes(planes.main.u, planes.main.uStride, w, hh);
        this.uploadPlanarGlTex(gl, this.yuvMainUvTex!, 1, twoChInt, twoChFmt, hw, hh, mainUvBytes, reallocMain);
      } else {
        const mainUBytes = this.compactPlaneBytes(planes.main.u, planes.main.uStride, hw, hh);
        const mainVBytes = this.compactPlaneBytes(planes.main.v, planes.main.vStride, hw, hh);
        this.uploadPlanarGlTex(gl, this.yuvMainUvTex!, 1, oneChInt, oneChFmt, hw, hh, mainUBytes, reallocMain);
        this.uploadPlanarGlTex(gl, this.yuvMainVTex!, 2, oneChInt, oneChFmt, hw, hh, mainVBytes, reallocMain);
      }

      if (planes.aux) {
        const auxYBytes = this.compactPlaneBytes(planes.aux.y, planes.aux.yStride, w, h);
        this.uploadPlanarGlTex(gl, this.yuvAuxYTex!, 3, oneChInt, oneChFmt, w, h, auxYBytes, reallocAux);
        if (planes.aux.uvInterleaved) {
          const auxUvBytes = this.compactPlaneBytes(planes.aux.u, planes.aux.uStride, w, hh);
          this.uploadPlanarGlTex(gl, this.yuvAuxUvTex!, 4, twoChInt, twoChFmt, hw, hh, auxUvBytes, reallocAux);
        } else {
          const auxUBytes = this.compactPlaneBytes(planes.aux.u, planes.aux.uStride, hw, hh);
          const auxVBytes = this.compactPlaneBytes(planes.aux.v, planes.aux.vStride, hw, hh);
          this.uploadPlanarGlTex(gl, this.yuvAuxUvTex!, 4, oneChInt, oneChFmt, hw, hh, auxUBytes, reallocAux);
          this.uploadPlanarGlTex(gl, this.yuvAuxVTex!, 5, oneChInt, oneChFmt, hw, hh, auxVBytes, reallocAux);
        }
      }

      this.yuvTexW = w;
      this.yuvTexH = h;
      this.yuvMainAllocatedMode = mainMode;
      this.yuvAuxAllocatedMode = auxMode;
      this.lastDualChromaMode = [mainMode, auxMode];
      this.lastRenderWasDualYuv444 = true;

      this.drawDualYuv444WebGLQuad(gl, w, h, isPix, mainMode, auxMode);
      if (this.minimapCanvas) {
        this.blitMinimapFromSource(this.canvas, targetW, targetH);
      }
      return;
    }

    const needed = w * h * 4;
    if (!this.yuvCpuRgbaScratch || this.yuvCpuRgbaScratch.byteLength < needed) {
      this.yuvCpuRgbaScratch = new Uint8Array(needed);
    }
    const rgba = reconstructYuv444RgbaCpu(
      w,
      h,
      planes.main,
      planes.aux,
      this.yuvCpuRgbaScratch
    );
    this.render(rgba.buffer as ArrayBuffer, rgba.byteOffset, w, h, sharpen);
  }

  public dispose(preserveCanvasPixels = false) {
    if (
      preserveCanvasPixels &&
      this.gl &&
      !this.gl.isContextLost() &&
      this.program &&
      this.texture &&
      this.texW > 0 &&
      this.texH > 0
    ) {
      this.redrawResidentWebGLTexture(true);
    }
    this.releaseHeldVideoFrame();
    this.minimapCanvas = null;
    this.minimapCtx = null;
    if (this.resizeRaf) {
      window.cancelAnimationFrame(this.resizeRaf);
      this.resizeRaf = 0;
    }
    if (this.resizeSettleTimer) {
      window.clearTimeout(this.resizeSettleTimer);
      this.resizeSettleTimer = 0;
    }
    if (this.resizeObserver) {
      this.resizeObserver.disconnect();
      this.resizeObserver = null;
    }
    if (this.offscreen2dCanvas) {
      this.offscreen2dCanvas.width = 0;
      this.offscreen2dCanvas.height = 0;
      this.offscreen2dCanvas = null;
      this.offscreen2dCtx = null;
    }
    if (this.minimapRgbaStagingCanvas) {
      this.minimapRgbaStagingCanvas.width = 0;
      this.minimapRgbaStagingCanvas.height = 0;
      this.minimapRgbaStagingCanvas = null;
      this.minimapRgbaStagingCtx = null;
    }
    this.offscreen2dHasFrame = false;
    this.offscreen2dDirtyFromMain = false;
    this.last2dFrameW = 0;
    this.last2dFrameH = 0;
    if (this.onContextLostBound) {
      this.canvas.removeEventListener("webglcontextlost", this.onContextLostBound, false);
      this.onContextLostBound = null;
    }
    this.canvas.removeEventListener("webglcontextrestored", this.onContextRestoredBound, false);
    if (this.gl) {
      if (this.texture) this.gl.deleteTexture(this.texture);
      if (this.hybridVideoStageTex) this.gl.deleteTexture(this.hybridVideoStageTex);
      if (this.hybridMaskTex) this.gl.deleteTexture(this.hybridMaskTex);
      if (this.hybridMaskProgram) this.gl.deleteProgram(this.hybridMaskProgram);
      if (this.hybridFbo && this.isWebGL2) {
        (this.gl as unknown as WebGL2RenderingContext).deleteFramebuffer(this.hybridFbo);
      }
      if (this.hybridMoveReadFbo && this.isWebGL2) {
        (this.gl as unknown as WebGL2RenderingContext).deleteFramebuffer(this.hybridMoveReadFbo);
      }
      if (this.yuvMainYTex) this.gl.deleteTexture(this.yuvMainYTex);
      if (this.yuvMainUvTex) this.gl.deleteTexture(this.yuvMainUvTex);
      if (this.yuvMainVTex) this.gl.deleteTexture(this.yuvMainVTex);
      if (this.yuvAuxYTex) this.gl.deleteTexture(this.yuvAuxYTex);
      if (this.yuvAuxUvTex) this.gl.deleteTexture(this.yuvAuxUvTex);
      if (this.yuvAuxVTex) this.gl.deleteTexture(this.yuvAuxVTex);
      if (this.vbo) this.gl.deleteBuffer(this.vbo);
      if (this.program) this.gl.deleteProgram(this.program);
      if (this.yuvProgram) this.gl.deleteProgram(this.yuvProgram);
    }
    this.gl = null;
    this.isWebGL2 = false;
    this.program = null;
    this.yuvProgram = null;
    this.texture = null;
    this.yuvMainYTex = null;
    this.yuvMainUvTex = null;
    this.yuvMainVTex = null;
    this.yuvAuxYTex = null;
    this.yuvAuxUvTex = null;
    this.yuvAuxVTex = null;
    this.yuvCpuRgbaScratch = null;
    this.yuvWebglRowScratch = null;
    this.hybridFbo = null;
    this.hybridMoveReadFbo = null;
    this.hybridVideoStageTex = null;
    this.hybridMaskTex = null;
    this.hybridMaskProgram = null;
    this.hybridMaskColsBytes = 0;
    this.hybridMaskRows = 0;
    this.hybridFboBoundW = 0;
    this.hybridFboBoundH = 0;
    this.hybridMoveFboBoundW = 0;
    this.hybridMoveFboBoundH = 0;
    this.resetHybridCpuBreakerCounters();
    this.hybridDecoder?.dispose();
    this.hybridDecoder = null;
    this.clearHybrid2dScratch();
    this.vbo = null;
    if (!preserveCanvasPixels) {
      this.canvas.width = 0;
      this.canvas.height = 0;
    }
  }
}
