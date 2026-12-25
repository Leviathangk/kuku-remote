/**
 * Hardware-accelerated HEVC (H.265) + H.264 WebCodecs decoder for KuKu Remote
 * (`VideoFrameCodec::HevcAnnexB` & `VideoFrameCodec::H264AnnexB`).
 *
 * Converts incoming Annex-B (`00 00 00 01` / `00 00 01`) access units into W3C-mandated ISO-BMFF
 * `hvcC` (`HEVCDecoderConfigurationRecord`) or `avcC` (`AVCDecoderConfigurationRecord`) + 4-byte
 * Big-Endian length-prefixed slices on the fly. Guarantees 100% hardware GPU `VideoDecoder`
 * compatibility across Apple WebKit (`iOS` / `macOS`) and Chromium/Blink (`Android` / `Windows` / `Linux`),
 * with automatic `<50ms` fallback from HEVC -> H.264 if a device's HEVC hardware pipeline fails.
 */
import { logDiag } from "./diagLogger.ts";
import {
  decideSilentStallAction,
  getEffectiveMaxInFlightDecodes,
  isDecoderQueueWedged,
} from "./webCodecsStallGuard.ts";
import type { VideoDecoderMode } from "./stageViewportPreferences.ts";

export function resolveDecoderHardwareAcceleration(
  mode: VideoDecoderMode,
  probedAccel: HardwareAcceleration = "prefer-hardware"
): HardwareAcceleration {
  if (mode === "software") return "prefer-software";
  if (mode === "hardware") return "prefer-hardware";
  return probedAccel;
}

const DESKTOP_MAX_IN_FLIGHT_HW_DECODES = 2;
const ANDROID_MAX_IN_FLIGHT_HW_DECODES = 4;

/**
 * Resolves the hardware `VideoDecoder` in-flight depth (`2` on Desktop to shave ~33ms of queue
 * latency on Windows/macOS/Linux; `4` on Android so MediaCodec 2-frame DPB pools never starve).
 */
export function getMaxInFlightHwDecodes(): number {
  if (typeof navigator !== "undefined" && /\bAndroid\b/i.test(navigator.userAgent)) {
    return ANDROID_MAX_IN_FLIGHT_HW_DECODES;
  }
  return DESKTOP_MAX_IN_FLIGHT_HW_DECODES;
}

/**
 * Computes the JS pending-chunk backlog cap for WebCodecs hardware decoding.
 * Must stay comfortably above the Rust `frame_ws::MAX_DOWNSTREAM_BURST_FRAMES` (8)
 * and absorb ~300-600ms of transient Wi-Fi/TCP bursts on Android so valid P-frames
 * are not discarded and do not trigger 2K HEVC IDR storms.
 */
/**
 * Adaptive keyframe-request backoff: repeated requests within 3s double the minimum spacing
 * (250ms → 2s max) so IDR storms on congested relay TCP cannot starve P-frames; any gap >= 3s resets it.
 */
export function nextKeyframeRequestBackoffMs(prevBackoffMs: number, sinceLastRequestMs: number): number {
  if (sinceLastRequestMs < 3000) {
    return Math.min(Math.max(prevBackoffMs, 250) * 2, 2000);
  }
  return 250;
}

export function resolveMaxPendingJsChunks(effectiveMaxInFlight: number): number {
  return effectiveMaxInFlight <= 2 ? 24 : 36;
}

export const LIVE_H264_PACKET_MAGIC = 0x34363248; // "H264" LE
export const LIVE_H264_FLAG_HYBRID_MASK = 1 << 5; // 32: atomic HybridVideoPrefix precedes bitstream

import { mergeHybridVideoMasks } from "./kukuTileDecoder.ts";

export interface HybridVideoMaskMeta {
  colorFlags: number;
  gridCols: number;
  dirtyTileBitmap: Uint8Array;
  isKeyframe: boolean;
}

const EMPTY_U8 = new Uint8Array(0);

export interface DualYuv444PacketParts {
  mainAnnexB: Uint8Array;
  auxAnnexB: Uint8Array;
}

/**
 * Parses a `VideoFrameCodec::H264Yuv444Dual` wire payload
 * `[main_len: u32 LE][main_annex_b][aux_annex_b]`.
 */
export function parseDualYuv444Packet(pkt: Uint8Array): DualYuv444PacketParts | null {
  if (pkt.byteLength < 6) {
    return null;
  }
  const dv = new DataView(pkt.buffer, pkt.byteOffset, pkt.byteLength);
  const mainLen = dv.getUint32(0, true);
  const end = 4 + mainLen;
  if (mainLen === 0 || end >= pkt.byteLength) {
    return null;
  }
  return {
    mainAnnexB: pkt.subarray(4, end),
    auxAnnexB: pkt.subarray(end),
  };
}

export interface Yuv420PlanarFrame {
  y: Uint8Array;
  yStride: number;
  u: Uint8Array;
  uStride: number;
  v: Uint8Array;
  vStride: number;
  /** `true` for NV12/NV21 (`u` holds interleaved UV or VU); `false` for I420 planar `u` + `v`. */
  uvInterleaved: boolean;
  /** `true` when `uvInterleaved` is NV21 (`[V, U]` byte order). */
  vuOrder?: boolean;
}

export interface DualYuv444Planes {
  width: number;
  height: number;
  main: Yuv420PlanarFrame;
  /** `null` when Aux is temporarily missing so callers can fall back smoothly to 4:2:0. */
  aux: Yuv420PlanarFrame | null;
}

/**
 * Reconstructs full-resolution BT.709 Video-Range RGBA8888 from a decoded Main + Aux 4:2:0
 * frame pair (exact inverse matching `h264_vt::reconstruct_yuv444_from_dual_nv12`).
 * When `aux` is `null`, falls back cleanly to 4:2:0 chroma upsampling from `main`.
 */
export function reconstructYuv444RgbaCpu(
  width: number,
  height: number,
  main: Yuv420PlanarFrame,
  aux: Yuv420PlanarFrame | null,
  outRgba?: Uint8Array | Uint8ClampedArray
): Uint8Array | Uint8ClampedArray {
  const ew = width | 0;
  const eh = height | 0;
  if (ew < 2 || eh < 2 || (ew & 1) !== 0 || (eh & 1) !== 0) {
    throw new Error("invalid even dimensions for YUV 4:4:4 reconstruction");
  }
  const needed = ew * eh * 4;
  const out = outRgba ?? new Uint8Array(needed);
  if (out.length < needed) {
    throw new Error("short RGBA output buffer for YUV 4:4:4 reconstruction");
  }

  const hw = ew >>> 1;
  const hh = eh >>> 1;
  const dstStride = ew * 4;
  const mainVu = main.vuOrder === true;
  const auxVu = aux?.vuOrder === true;

  for (let j = 0; j < hh; j++) {
    const y0 = 2 * j;
    const y1 = y0 + 1;
    const ymOff0 = y0 * main.yStride;
    const ymOff1 = y1 * main.yStride;
    const yaOff0 = aux ? y0 * aux.yStride : 0;
    const yaOff1 = aux ? y1 * aux.yStride : 0;
    const dstOff0 = y0 * dstStride;
    const dstOff1 = y1 * dstStride;

    for (let i = 0; i < hw; i++) {
      const x0 = 2 * i;
      const x1 = x0 + 1;
      const o0 = x0 * 4;
      const o1 = x1 * 4;

      let um0: number;
      let vm0: number;
      if (main.uvInterleaved) {
        const uvOff = j * main.uStride + i * 2;
        if (mainVu) {
          vm0 = main.u[uvOff];
          um0 = main.u[uvOff + 1];
        } else {
          um0 = main.u[uvOff];
          vm0 = main.u[uvOff + 1];
        }
      } else {
        um0 = main.u[j * main.uStride + i];
        vm0 = main.v[j * main.vStride + i];
      }

      let u01: number;
      let v01: number;
      let u10: number;
      let v10: number;
      let u11: number;
      let v11: number;
      if (aux) {
        if (aux.uvInterleaved) {
          const uvOff = j * aux.uStride + i * 2;
          if (auxVu) {
            v10 = aux.u[uvOff];
            u10 = aux.u[uvOff + 1];
          } else {
            u10 = aux.u[uvOff];
            v10 = aux.u[uvOff + 1];
          }
        } else {
          u10 = aux.u[j * aux.uStride + i];
          v10 = aux.v[j * aux.vStride + i];
        }
        u01 = aux.y[yaOff0 + i];
        v01 = aux.y[yaOff0 + hw + i];
        u11 = aux.y[yaOff1 + i];
        v11 = aux.y[yaOff1 + hw + i];
      } else {
        u01 = um0;
        v01 = vm0;
        u10 = um0;
        v10 = vm0;
        u11 = um0;
        v11 = vm0;
      }

      // Pixel (x0, y0)
      {
        const c = main.y[ymOff0 + x0] - 16;
        const d = um0 - 128;
        const e = vm0 - 128;
        const yTerm = 76309 * c + 32768;
        const r = (yTerm + 117489 * e) >> 16;
        const g = (yTerm - 13975 * d - 34925 * e) >> 16;
        const b = (yTerm + 138438 * d) >> 16;
        const p = dstOff0 + o0;
        out[p] = r < 0 ? 0 : r > 255 ? 255 : r;
        out[p + 1] = g < 0 ? 0 : g > 255 ? 255 : g;
        out[p + 2] = b < 0 ? 0 : b > 255 ? 255 : b;
        out[p + 3] = 255;
      }

      // Pixel (x1, y0)
      {
        const c = main.y[ymOff0 + x1] - 16;
        const d = u01 - 128;
        const e = v01 - 128;
        const yTerm = 76309 * c + 32768;
        const r = (yTerm + 117489 * e) >> 16;
        const g = (yTerm - 13975 * d - 34925 * e) >> 16;
        const b = (yTerm + 138438 * d) >> 16;
        const p = dstOff0 + o1;
        out[p] = r < 0 ? 0 : r > 255 ? 255 : r;
        out[p + 1] = g < 0 ? 0 : g > 255 ? 255 : g;
        out[p + 2] = b < 0 ? 0 : b > 255 ? 255 : b;
        out[p + 3] = 255;
      }

      // Pixel (x0, y1)
      {
        const c = main.y[ymOff1 + x0] - 16;
        const d = u10 - 128;
        const e = v10 - 128;
        const yTerm = 76309 * c + 32768;
        const r = (yTerm + 117489 * e) >> 16;
        const g = (yTerm - 13975 * d - 34925 * e) >> 16;
        const b = (yTerm + 138438 * d) >> 16;
        const p = dstOff1 + o0;
        out[p] = r < 0 ? 0 : r > 255 ? 255 : r;
        out[p + 1] = g < 0 ? 0 : g > 255 ? 255 : g;
        out[p + 2] = b < 0 ? 0 : b > 255 ? 255 : b;
        out[p + 3] = 255;
      }

      // Pixel (x1, y1)
      {
        const c = main.y[ymOff1 + x1] - 16;
        const d = u11 - 128;
        const e = v11 - 128;
        const yTerm = 76309 * c + 32768;
        const r = (yTerm + 117489 * e) >> 16;
        const g = (yTerm - 13975 * d - 34925 * e) >> 16;
        const b = (yTerm + 138438 * d) >> 16;
        const p = dstOff1 + o1;
        out[p] = r < 0 ? 0 : r > 255 ? 255 : r;
        out[p + 1] = g < 0 ? 0 : g > 255 ? 255 : g;
        out[p + 2] = b < 0 ? 0 : b > 255 ? 255 : b;
        out[p + 3] = 255;
      }
    }
  }

  return out;
}

function canCopyYuvPlanarFromVideoFrame(frame: VideoFrame): boolean {
  const fmt = frame.format as string | null;
  return (
    (fmt === "NV12" || fmt === "NV21" || fmt === "I420" || fmt === "I420A") &&
    typeof frame.allocationSize === "function" &&
    typeof frame.copyTo === "function"
  );
}

/**
 * Copies planar Y/U/V/UV bytes from a WebCodecs `VideoFrame` and IMMEDIATELY calls
 * `frame.close()` in `finally` so Windows WebView2 D3D11 keyed-mutex handles & Android
 * `AImageReader` surfaces never leak.
 */
async function extractYuv420PlanarAndClose(
  frame: VideoFrame,
  reusableBacking?: Uint8Array
): Promise<{ planar: Yuv420PlanarFrame; backing: Uint8Array } | null> {
  try {
    const fmt = frame.format as string | null;
    if (fmt !== "NV12" && fmt !== "NV21" && fmt !== "I420" && fmt !== "I420A") {
      return null;
    }
    const allocSize = frame.allocationSize();
    if (!Number.isFinite(allocSize) || allocSize <= 0) {
      return null;
    }
    const backing =
      reusableBacking && reusableBacking.byteLength >= allocSize
        ? reusableBacking
        : new Uint8Array(allocSize);
    const layout = await frame.copyTo(backing);
    const vr = frame.visibleRect;
    const vx = vr ? Math.max(0, vr.x & ~1) : 0;
    const vy = vr ? Math.max(0, vr.y & ~1) : 0;
    const visW = vr?.width || frame.displayWidth || frame.codedWidth;
    const visH = vr?.height || frame.displayHeight || frame.codedHeight;
    const ew = visW & ~1;
    const eh = visH & ~1;
    if (ew < 2 || eh < 2 || !layout || layout.length < 2) {
      return null;
    }

    const yLayout = layout[0];
    const yStart = yLayout.offset + vy * yLayout.stride + vx;
    const yEnd = Math.min(backing.byteLength, yStart + (eh - 1) * yLayout.stride + ew);
    if (yEnd <= yStart) return null;
    const ySlice = backing.subarray(yStart, yEnd);

    const hh = eh >>> 1;
    const hw = ew >>> 1;
    if (fmt === "NV12" || fmt === "NV21") {
      const uvLayout = layout[1];
      const uvStart = uvLayout.offset + (vy >>> 1) * uvLayout.stride + vx;
      const uvEnd = Math.min(backing.byteLength, uvStart + (hh - 1) * uvLayout.stride + ew);
      if (uvEnd <= uvStart) return null;
      return {
        planar: {
          y: ySlice,
          yStride: yLayout.stride,
          u: backing.subarray(uvStart, uvEnd),
          uStride: uvLayout.stride,
          v: EMPTY_U8,
          vStride: 0,
          uvInterleaved: true,
          vuOrder: fmt === "NV21",
        },
        backing,
      };
    }

    if (layout.length < 3) return null;
    const uLayout = layout[1];
    const vLayout = layout[2];
    const uStart = uLayout.offset + (vy >>> 1) * uLayout.stride + (vx >>> 1);
    const vStart = vLayout.offset + (vy >>> 1) * vLayout.stride + (vx >>> 1);
    const uEnd = Math.min(backing.byteLength, uStart + (hh - 1) * uLayout.stride + hw);
    const vEnd = Math.min(backing.byteLength, vStart + (hh - 1) * vLayout.stride + hw);
    if (uEnd <= uStart || vEnd <= vStart) return null;
    return {
      planar: {
        y: ySlice,
        yStride: yLayout.stride,
        u: backing.subarray(uStart, uEnd),
        uStride: uLayout.stride,
        v: backing.subarray(vStart, vEnd),
        vStride: vLayout.stride,
        uvInterleaved: false,
      },
      backing,
    };
  } catch {
    return null;
  } finally {
    try {
      frame.close();
    } catch {
      // ignore
    }
  }
}

function minAv1LevelForSize(width: number, height: number): number {
  const w = Math.max(0, Math.floor(width || 0));
  const h = Math.max(0, Math.floor(height || 0));
  const pixels = w * h;
  const maxDim = Math.max(w, h);
  if (pixels > 3840 * 2160 || maxDim > 4096) return 16; // Level 6.0+
  if (pixels > 1920 * 1080 || maxDim > 2048) return 12; // Level 5.0+ (covers 2560x1440 & 4K)
  return 8; // Level 4.0+ (1080p)
}

function parseAv1CodecLevel(codec: string | null | undefined): number | null {
  if (!codec) return null;
  const m = /^av01\.(\d)\.(\d{2})([MH])\.(\d{2})$/.exec(codec.trim());
  if (!m) return null;
  const lvl = Number.parseInt(m[2], 10);
  return Number.isFinite(lvl) ? lvl : null;
}

export function pickAv1CodecForSize(
  width: number,
  height: number,
  preferred?: string | null
): string {
  const minLvl = minAv1LevelForSize(width, height);
  const prefLvl = parseAv1CodecLevel(preferred);
  if (preferred && prefLvl !== null && prefLvl >= minLvl) {
    return preferred.trim();
  }
  if (minLvl >= 16) return "av01.0.17M.08"; // Level 6.1 (8K@60)
  if (minLvl >= 12) return "av01.0.13M.08"; // Level 5.1 (4K@60 / 1440p@120)
  return "av01.0.09M.08"; // Level 4.1 (1080p@60)
}

export function pickVp9CodecForSize(
  width: number,
  height: number,
  preferred?: string | null
): string {
  const w = Math.max(0, Math.floor(width || 0));
  const h = Math.max(0, Math.floor(height || 0));
  const pixels = w * h;
  const maxDim = Math.max(w, h);
  const minLvl =
    pixels > 3840 * 2160 || maxDim > 4096
      ? 60
      : pixels > 1920 * 1080 || maxDim > 2048
      ? 50
      : pixels > 1280 * 720 || maxDim > 1280
      ? 40
      : 31;
  if (preferred) {
    const m = /^vp09\.(\d{2})\.(\d{2})\.(\d{2})$/.exec(preferred.trim());
    if (m) {
      const lvl = Number.parseInt(m[2], 10);
      if (Number.isFinite(lvl) && lvl >= minLvl) {
        return preferred.trim();
      }
    }
  }
  if (minLvl >= 60) return "vp09.00.61.08";
  if (minLvl >= 50) return "vp09.00.51.08";
  if (minLvl >= 40) return "vp09.00.41.08";
  return "vp09.00.31.08";
}

export function parseAv1SequenceHeaderCodec(data: Uint8Array): string | null {
  let pos = 0;
  while (pos < data.byteLength) {
    const header = data[pos++];
    if ((header & 0x80) !== 0) return null; // obu_forbidden_bit must be 0
    const obuType = (header >> 3) & 0x0f;
    const hasExt = (header & 0x04) !== 0;
    const hasSize = (header & 0x02) !== 0;
    if (hasExt) {
      if (pos >= data.byteLength) return null;
      pos += 1;
    }
    if (!hasSize) return null;
    let obuSize = 0;
    let shift = 0;
    let sizeOk = false;
    while (pos < data.byteLength && shift < 28) {
      const b = data[pos++];
      obuSize += (b & 0x7f) * 2 ** shift;
      if ((b & 0x80) === 0) {
        sizeOk = true;
        break;
      }
      shift += 7;
    }
    if (!sizeOk || obuSize <= 0 || pos + obuSize > data.byteLength) return null;
    if (obuType === 1) {
      const end = pos + obuSize;
      let bitPos = pos * 8;
      const endBit = end * 8;
      const readBits = (n: number): number | null => {
        if (bitPos + n > endBit) return null;
        let val = 0;
        for (let i = 0; i < n; i++) {
          const byteIdx = bitPos >>> 3;
          const shiftInByte = 7 - (bitPos & 7);
          val = val * 2 + ((data[byteIdx] >>> shiftInByte) & 1);
          bitPos += 1;
        }
        return val;
      };
      const skipUvlc = (): boolean => {
        let leadingZeros = 0;
        while (leadingZeros < 32) {
          const b = readBits(1);
          if (b === null) return false;
          if (b === 1) break;
          leadingZeros += 1;
        }
        if (leadingZeros >= 32) return false;
        return leadingZeros === 0 || readBits(leadingZeros) !== null;
      };
      const seqProfile = readBits(3);
      const stillPicture = readBits(1);
      const reduced = readBits(1);
      if (seqProfile === null || stillPicture === null || reduced === null) return null;
      let levelIdx: number | null = null;
      let tier = 0;
      if (reduced === 1) {
        levelIdx = readBits(5);
      } else {
        const timingPresent = readBits(1);
        if (timingPresent === null) return null;
        let decoderModelPresent = 0;
        if (timingPresent === 1) {
          if (readBits(32) === null || readBits(32) === null) return null;
          const eqInterval = readBits(1);
          if (eqInterval === null) return null;
          if (eqInterval === 1 && !skipUvlc()) return null;
          const dm = readBits(1);
          if (dm === null) return null;
          decoderModelPresent = dm;
          if (decoderModelPresent === 1) {
            if (
              readBits(5) === null ||
              readBits(32) === null ||
              readBits(5) === null ||
              readBits(5) === null
            ) {
              return null;
            }
          }
        }
        if (readBits(1) === null) return null; // initial_display_delay_present_flag
        const opCountMinus1 = readBits(5);
        if (opCountMinus1 === null) return null;
        if (readBits(12) === null) return null; // operating_point_idc[0]
        levelIdx = readBits(5);
        if (levelIdx === null) return null;
        if (levelIdx > 7) {
          const tBit = readBits(1);
          if (tBit === null) return null;
          tier = tBit;
        }
      }
      if (levelIdx === null || levelIdx < 0 || levelIdx > 31) return null;
      const lvlStr = String(levelIdx).padStart(2, "0");
      return `av01.${seqProfile}.${lvlStr}${tier === 1 ? "H" : "M"}.08`;
    }
    pos += obuSize;
  }
  return null;
}

export interface H264CodecSupport {
  codec: string;
  hardwareAcceleration: HardwareAcceleration;
  hevcCodec?: string | null;
  hevcHardware?: boolean;
  av1Codec?: string | null;
  av1Hardware?: boolean;
  vp9Codec?: string | null;
  vp9Hardware?: boolean;
}

let cachedCodecProbe: Promise<H264CodecSupport | null> | null = null;
let earlyNonHwProbeRetried = false;
let loggedPreferHwFallback = false;

export function probeWebCodecsH264(): Promise<H264CodecSupport | null> {
  if (cachedCodecProbe) return cachedCodecProbe;
  const startedAt = typeof performance !== "undefined" ? performance.now() : 9999;
  const probePromise = (async (): Promise<H264CodecSupport | null> => {
    if (
      typeof window === "undefined" ||
      typeof VideoDecoder === "undefined" ||
      typeof EncodedVideoChunk === "undefined"
    ) {
      return null;
    }

    let hevcCodec: string | null = null;
    let hevcHardware = false;
    // Probe HEVC `prefer-hardware` on all platforms (including Windows WebView2 & Android WebView)
    // instead of a hardcoded UA ban; runtime 2-error / slow-decode fallback protects faulty drivers (`docs/33` §3).
    const hevcCandidates = [
      "hvc1.1.6.L120.B0",
      "hev1.1.6.L120.B0",
      "hvc1.1.6.L93.B0",
      "hev1.1.6.L93.B0",
    ];
    for (const candidate of hevcCandidates) {
      try {
        const res = await VideoDecoder.isConfigSupported({
          codec: candidate,
          hardwareAcceleration: "prefer-hardware",
          optimizeForLatency: true,
        });
        if (res?.supported) {
          hevcCodec = candidate;
          hevcHardware = true;
          break;
        }
      } catch {
        // Try next HEVC candidate
      }
    }

    let av1Codec: string | null = null;
    let av1Hardware = false;
    const av1Candidates = ["av01.0.13M.08", "av01.0.12M.08", "av01.0.09M.08", "av01.0.08M.08"];
    for (const hwMode of ["prefer-hardware", "no-preference"] as HardwareAcceleration[]) {
      for (const candidate of av1Candidates) {
        try {
          const res = await VideoDecoder.isConfigSupported({
            codec: candidate,
            hardwareAcceleration: hwMode,
            optimizeForLatency: true,
          });
          if (res?.supported) {
            av1Codec = candidate;
            av1Hardware = hwMode === "prefer-hardware";
            break;
          }
        } catch {
          // Try next AV1 candidate
        }
      }
      if (av1Codec) break;
    }

    let vp9Codec: string | null = null;
    let vp9Hardware = false;
    const vp9Candidates = ["vp09.00.51.08", "vp09.00.50.08", "vp09.00.41.08", "vp09.00.31.08"];
    for (const hwMode of ["prefer-hardware", "no-preference"] as HardwareAcceleration[]) {
      for (const candidate of vp9Candidates) {
        try {
          const res = await VideoDecoder.isConfigSupported({
            codec: candidate,
            hardwareAcceleration: hwMode,
            optimizeForLatency: true,
          });
          if (res?.supported) {
            vp9Codec = candidate;
            vp9Hardware = hwMode === "prefer-hardware";
            break;
          }
        } catch {
          // Try next VP9 candidate
        }
      }
      if (vp9Codec) break;
    }

    const candidates = [
      "avc1.64002a",
      "avc1.640028",
      "avc1.4d402a",
      "avc1.4d4028",
      "avc1.42e02a",
      "avc1.42e028",
      "avc1.42c028",
      "avc1.420028",
      "avc1.42e01f",
      "avc1.42c01f",
      "avc1.42001f",
    ];
    const accelModes: HardwareAcceleration[] = ["prefer-hardware", "no-preference"];
    for (const hardwareAcceleration of accelModes) {
      for (const codec of candidates) {
        try {
          const res = await VideoDecoder.isConfigSupported({
            codec,
            hardwareAcceleration,
            optimizeForLatency: true,
          });
          if (res?.supported) {
            if (hardwareAcceleration !== "prefer-hardware" && !loggedPreferHwFallback) {
              loggedPreferHwFallback = true;
              logDiag(
                "warn",
                "video.decoder",
                `WebCodecs prefer-hardware unsupported; fell back to ${hardwareAcceleration} (${codec})`
              );
            }
            return {
              codec,
              hardwareAcceleration,
              hevcCodec,
              hevcHardware,
              av1Codec,
              av1Hardware,
              vp9Codec,
              vp9Hardware,
            };
          }
        } catch {
          // Try next candidate
        }
      }
    }
    if (hevcCodec) {
      return {
        codec: hevcCodec,
        hardwareAcceleration: "prefer-hardware",
        hevcCodec,
        hevcHardware,
        av1Codec,
        av1Hardware,
        vp9Codec,
        vp9Hardware,
      };
    }
    if (av1Codec) {
      return {
        codec: av1Codec,
        hardwareAcceleration: av1Hardware ? "prefer-hardware" : "no-preference",
        hevcCodec,
        hevcHardware,
        av1Codec,
        av1Hardware,
        vp9Codec,
        vp9Hardware,
      };
    }
    if (vp9Codec) {
      return {
        codec: vp9Codec,
        hardwareAcceleration: vp9Hardware ? "prefer-hardware" : "no-preference",
        hevcCodec,
        hevcHardware,
        av1Codec,
        av1Hardware,
        vp9Codec,
        vp9Hardware,
      };
    }
    return null;
  })();
  const wrappedProbe = probePromise.then((res) => {
    if (
      !earlyNonHwProbeRetried &&
      startedAt < 4000 &&
      (!res || res.hardwareAcceleration !== "prefer-hardware")
    ) {
      earlyNonHwProbeRetried = true;
      if (cachedCodecProbe === wrappedProbe) {
        cachedCodecProbe = null;
      }
    }
    return res;
  });
  cachedCodecProbe = wrappedProbe;
  return wrappedProbe;
}

function hexByte(b: number): string {
  return (b & 0xff).toString(16).padStart(2, "0");
}

function arraysEqual(a: Uint8Array | null, b: Uint8Array): boolean {
  if (!a || a.byteLength !== b.byteLength) return false;
  for (let i = 0; i < a.byteLength; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

interface ParsedAnnexBFrame {
  sps: Uint8Array | null;
  pps: Uint8Array | null;
  avccPayload: Uint8Array | null;
  hasIdr: boolean;
}

/**
 * Splits an Annex-B byte slice into NAL units (`SPS`, `PPS`, and 4-byte length-prefixed VCL/SEI slices).
 */
// Reusable scratch buffers for zero-allocation 144Hz Annex-B -> AVCC slicing
// (`new EncodedVideoChunk({ data })` copies `data` synchronously per W3C WebCodecs spec).
let sharedNalStarts = new Int32Array(128);
let sharedNalEnds = new Int32Array(128);
let sharedSliceIdxs = new Int32Array(128);
let sharedAvccScratch = new Uint8Array(262_144);
let sharedAvccView = new DataView(sharedAvccScratch.buffer);

function parseAnnexBToAvc(annexB: Uint8Array): ParsedAnnexBFrame {
  const len = annexB.byteLength;
  let nalCount = 0;
  let i = 0;
  let nalStart = -1;

  while (i + 2 < len) {
    if (annexB[i] === 0 && annexB[i + 1] === 0) {
      let scLen = 0;
      if (annexB[i + 2] === 1) {
        scLen = 3;
      } else if (i + 3 < len && annexB[i + 2] === 0 && annexB[i + 3] === 1) {
        scLen = 4;
      }
      if (scLen > 0) {
        if (nalStart >= 0 && i > nalStart) {
          if (nalCount >= sharedNalStarts.length) {
            const grown = sharedNalStarts.length * 2;
            const ns = new Int32Array(grown);
            const ne = new Int32Array(grown);
            ns.set(sharedNalStarts);
            ne.set(sharedNalEnds);
            sharedNalStarts = ns;
            sharedNalEnds = ne;
            sharedSliceIdxs = new Int32Array(grown);
          }
          sharedNalStarts[nalCount] = nalStart;
          sharedNalEnds[nalCount] = i;
          nalCount++;
        }
        nalStart = i + scLen;
        i += scLen;
        continue;
      }
    }
    i++;
  }
  if (nalStart >= 0 && nalStart < len) {
    if (nalCount >= sharedNalStarts.length) {
      const grown = sharedNalStarts.length * 2;
      const ns = new Int32Array(grown);
      const ne = new Int32Array(grown);
      ns.set(sharedNalStarts);
      ne.set(sharedNalEnds);
      sharedNalStarts = ns;
      sharedNalEnds = ne;
      sharedSliceIdxs = new Int32Array(grown);
    }
    sharedNalStarts[nalCount] = nalStart;
    sharedNalEnds[nalCount] = len;
    nalCount++;
  }

  let sps: Uint8Array | null = null;
  let pps: Uint8Array | null = null;
  let hasIdr = false;
  let totalSliceBytes = 0;
  let sliceCount = 0;

  for (let idx = 0; idx < nalCount; idx++) {
    const s = sharedNalStarts[idx];
    let end = sharedNalEnds[idx];
    while (end > s && annexB[end - 1] === 0) {
      end--;
    }
    sharedNalEnds[idx] = end;
    const naluLen = end - s;
    if (naluLen <= 0) continue;
    const nalType = annexB[s] & 0x1f;
    if (nalType === 7) {
      sps = annexB.subarray(s, end);
    } else if (nalType === 8) {
      pps = annexB.subarray(s, end);
    } else if (nalType === 9) {
      // Skip AUD (Access Unit Delimiter) in length-prefixed avc mode
    } else {
      if (nalType === 5) hasIdr = true;
      sharedSliceIdxs[sliceCount++] = idx;
      totalSliceBytes += 4 + naluLen;
    }
  }

  if (totalSliceBytes === 0) {
    return { sps, pps, avccPayload: null, hasIdr };
  }

  if (totalSliceBytes > sharedAvccScratch.byteLength) {
    let nextCap = sharedAvccScratch.byteLength * 2;
    while (nextCap < totalSliceBytes) nextCap *= 2;
    sharedAvccScratch = new Uint8Array(nextCap);
    sharedAvccView = new DataView(sharedAvccScratch.buffer);
  }

  let pos = 0;
  for (let k = 0; k < sliceCount; k++) {
    const idx = sharedSliceIdxs[k];
    const s = sharedNalStarts[idx];
    const e = sharedNalEnds[idx];
    const naluLen = e - s;
    sharedAvccView.setUint32(pos, naluLen, false); // Big-Endian 4-byte NALU length
    pos += 4;
    sharedAvccScratch.set(annexB.subarray(s, e), pos);
    pos += naluLen;
  }

  return { sps, pps, avccPayload: sharedAvccScratch.subarray(0, totalSliceBytes), hasIdr };
}

const H264_HIGH_PROFILE_IDCS = new Set([
  100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135,
]);

class SpsBitReader {
  private data: Uint8Array;
  private bitPos = 0;
  private maxBits: number;

  constructor(rbsp: Uint8Array, maxBits: number) {
    this.data = rbsp;
    this.maxBits = maxBits;
  }

  readBit(): number {
    if (this.bitPos >= this.maxBits) {
      throw new Error("SPS RBSP EOF");
    }
    const byteIdx = this.bitPos >>> 3;
    const shift = 7 - (this.bitPos & 7);
    this.bitPos++;
    return (this.data[byteIdx] >>> shift) & 1;
  }

  readBits(n: number): number {
    let val = 0;
    for (let i = 0; i < n; i++) {
      val = (val << 1) | this.readBit();
    }
    return val >>> 0;
  }

  readUe(): number {
    let zeros = 0;
    while (this.readBit() === 0) {
      zeros++;
      if (zeros > 31) throw new Error("Invalid Exp-Golomb in SPS");
    }
    if (zeros === 0) return 0;
    return ((1 << zeros) - 1 + this.readBits(zeros)) >>> 0;
  }

  remainingBits(): number {
    return this.maxBits - this.bitPos;
  }
}

class SpsBitWriter {
  private bytes: number[] = [];
  private curByte = 0;
  private bitOffset = 0;

  writeBit(bit: number) {
    this.curByte = (this.curByte << 1) | (bit & 1);
    this.bitOffset++;
    if (this.bitOffset === 8) {
      this.bytes.push(this.curByte & 0xff);
      this.curByte = 0;
      this.bitOffset = 0;
    }
  }

  writeBits(val: number, n: number) {
    for (let i = n - 1; i >= 0; i--) {
      this.writeBit((val >>> i) & 1);
    }
  }

  writeUe(val: number) {
    const codeNum = (val >>> 0) + 1;
    const bitLen = 32 - Math.clz32(codeNum);
    const leadingZeros = bitLen - 1;
    for (let i = 0; i < leadingZeros; i++) {
      this.writeBit(0);
    }
    this.writeBits(codeNum, bitLen);
  }

  finishRbsp(): Uint8Array {
    // rbsp_stop_one_bit = 1, followed by alignment zero bits
    this.writeBit(1);
    while (this.bitOffset !== 0) {
      this.writeBit(0);
    }
    return new Uint8Array(this.bytes);
  }
}

/**
 * WebRTC-style H.264 SPS VUI zero-reorder rewriter (ISO/IEC 14496-10 §7.3.2.1.1 & Annex E.1.1).
 * Injects `bitstream_restriction_flag = 1`, `max_num_reorder_frames = 0`, and
 * `max_dec_frame_buffering = max(1, max_num_ref_frames)` so Android Qualcomm/MediaTek/Exynos
 * hardware `MediaCodec` decoders emit every frame immediately (`0` DPB reorder queue hold!).
 */
export function rewriteH264SpsForZeroLatency(
  sps: Uint8Array,
  zeroHrdBitrates = false,
  colorFlags?: number,
  minLevelIdc = 0
): Uint8Array {
  if (sps.byteLength < 4 || (sps[0] & 0x1f) !== 7) return sps;
  try {
    // 1. Strip 00 00 03 emulation prevention bytes from SPS RBSP payload
    const rbsp = new Uint8Array(sps.byteLength - 1);
    let rbspLen = 0;
    let zeroRun = 0;
    for (let i = 1; i < sps.byteLength; i++) {
      const b = sps[i];
      if (zeroRun >= 2 && b === 0x03) {
        zeroRun = 0;
        continue;
      }
      rbsp[rbspLen++] = b;
      zeroRun = b === 0 ? zeroRun + 1 : 0;
    }
    while (rbspLen > 0 && rbsp[rbspLen - 1] === 0) {
      rbspLen--;
    }
    if (rbspLen < 3) return sps;
    const lastByte = rbsp[rbspLen - 1];
    let stopBitFromLsb = 0;
    while (stopBitFromLsb < 8 && ((lastByte >>> stopBitFromLsb) & 1) === 0) {
      stopBitFromLsb++;
    }
    const maxBits = rbspLen * 8 - (stopBitFromLsb + 1);
    if (maxBits < 24) return sps;

    const r = new SpsBitReader(rbsp, maxBits);
    const w = new SpsBitWriter();
    const copyBit = (): number => {
      const b = r.readBit();
      w.writeBit(b);
      return b;
    };
    const copyBits = (n: number): number => {
      const v = r.readBits(n);
      w.writeBits(v, n);
      return v;
    };
    const copyExpGolomb = (): number => {
      const v = r.readUe();
      w.writeUe(v);
      return v;
    };

    const profileIdc = copyBits(8);
    copyBits(8); // constraint_set0..5_flag + reserved_zero_2bits
    const origLevelIdc = r.readBits(8);
    const effLevelIdc = Math.max(origLevelIdc, minLevelIdc & 0xff);
    w.writeBits(effLevelIdc, 8);
    copyExpGolomb(); // seq_parameter_set_id

    if (H264_HIGH_PROFILE_IDCS.has(profileIdc)) {
      const chromaFormatIdc = copyExpGolomb();
      if (chromaFormatIdc === 3) {
        copyBit(); // separate_colour_plane_flag
      }
      copyExpGolomb(); // bit_depth_luma_minus8
      copyExpGolomb(); // bit_depth_chroma_minus8
      copyBit(); // qpprime_y_zero_transform_bypass_flag
      const scalingMatrixPresent = copyBit();
      if (scalingMatrixPresent === 1) {
        const listCount = chromaFormatIdc !== 3 ? 8 : 12;
        for (let i = 0; i < listCount; i++) {
          if (copyBit() === 1) {
            const size = i < 6 ? 16 : 64;
            let lastScale = 8;
            let nextScale = 8;
            for (let j = 0; j < size; j++) {
              if (nextScale !== 0) {
                const codeNum = copyExpGolomb();
                const deltaScale = (codeNum & 1) !== 0 ? (codeNum + 1) >> 1 : -(codeNum >>> 1);
                nextScale = (lastScale + deltaScale + 256) & 0xff;
              }
              lastScale = nextScale === 0 ? lastScale : nextScale;
            }
          }
        }
      }
    }

    copyExpGolomb(); // log2_max_frame_num_minus4
    const pocType = copyExpGolomb();
    if (pocType === 0) {
      copyExpGolomb(); // log2_max_pic_order_cnt_lsb_minus4
    } else if (pocType === 1) {
      copyBit(); // delta_pic_order_always_zero_flag
      copyExpGolomb(); // offset_for_non_ref_pic (se)
      copyExpGolomb(); // offset_for_top_to_bottom_field (se)
      const numCycle = copyExpGolomb();
      if (numCycle > 255) return sps;
      for (let i = 0; i < numCycle; i++) {
        copyExpGolomb(); // offset_for_ref_frame[i] (se)
      }
    }

    const maxNumRefFrames = copyExpGolomb();
    if (maxNumRefFrames > 16) return sps;
    copyBit(); // gaps_in_frame_num_value_allowed_flag
    copyExpGolomb(); // pic_width_in_mbs_minus1
    copyExpGolomb(); // pic_height_in_map_units_minus1
    const frameMbsOnly = copyBit();
    if (frameMbsOnly === 0) {
      copyBit(); // mb_adaptive_frame_field_flag
    }
    copyBit(); // direct_8x8_inference_flag
    if (copyBit() === 1) {
      copyExpGolomb();
      copyExpGolomb();
      copyExpGolomb();
      copyExpGolomb();
    }

    const vuiPresent = r.readBit();
    w.writeBit(1); // Force vui_parameters_present_flag = 1
    let mvOverPic = 1;
    let maxBytesDenom = 0;
    let maxBitsDenom = 0;
    let log2MvH = 13;
    let log2MvV = 11;
    let decBufFrames = Math.max(1, maxNumRefFrames);
    let injectedColorVui = false;
    const hasColorOverride = colorFlags !== undefined;
    const colorFullRange = hasColorOverride ? colorFlags & 1 : 0;
    const colorMatrixCode = hasColorOverride ? (colorFlags >> 1) & 3 : 0;
    // ITU-T H.264 Annex E Tables E-3/E-4/E-5:
    // Use IEC 61966-2-1 sRGB transfer (`13`) for all SDR desktop capture streams so
    // WebKit / Chromium do not apply BT.709/BT.1886 dark-toe gamma crush relative to lossless kuku-tile sRGB patches.
    // 0 -> BT.709 primaries/matrix + sRGB transfer (1,13,1)
    // 1 -> BT.601 primaries/matrix + sRGB transfer (6,13,6)
    // 2 -> BT.2020 primaries/matrix + sRGB transfer (9,13,9)
    const [colorPrimaries, colorTransfer, colorMatrix] =
      colorMatrixCode === 1
        ? [6, 13, 6]
        : colorMatrixCode === 2
        ? [9, 13, 9]
        : [1, 13, 1];
    if (vuiPresent === 0) {
      if (hasColorOverride) {
        w.writeBit(0); // aspect_ratio_info_present_flag
        w.writeBit(0); // overscan_info_present_flag
        w.writeBit(1); // video_signal_type_present_flag
        w.writeBits(5, 3); // video_format = unspecified
        w.writeBit(colorFullRange);
        w.writeBit(1); // colour_description_present_flag
        w.writeBits(colorPrimaries, 8);
        w.writeBits(colorTransfer, 8);
        w.writeBits(colorMatrix, 8);
        w.writeBits(0, 5); // chroma_loc=0, timing=0, nal_hrd=0, vcl_hrd=0, pic_struct=0
        injectedColorVui = true;
      } else {
        // aspect_ratio=0, overscan=0, video_signal=0, chroma_loc=0, timing=0, nal_hrd=0, vcl_hrd=0, pic_struct=0
        w.writeBits(0, 8);
      }
    } else {
      if (copyBit() === 1) {
        const arIdc = copyBits(8);
        if (arIdc === 255) {
          copyBits(16);
          copyBits(16);
        }
      }
      if (copyBit() === 1) {
        copyBit(); // overscan_appropriate_flag
      }
      const videoSignalPresent = r.readBit();
      if (videoSignalPresent === 1) {
        w.writeBit(1);
        if (hasColorOverride) {
          const origVideoFormat = r.readBits(3);
          const origFullRange = r.readBit();
          const colourDescPresent = r.readBit();
          let origPrim = 0;
          let origTrc = 0;
          let origMat = 0;
          if (colourDescPresent === 1) {
            origPrim = r.readBits(8);
            origTrc = r.readBits(8);
            origMat = r.readBits(8);
          }
          w.writeBits(origVideoFormat, 3);
          w.writeBit(colorFullRange);
          w.writeBit(1); // colour_description_present_flag = 1
          w.writeBits(colorPrimaries, 8);
          w.writeBits(colorTransfer, 8);
          w.writeBits(colorMatrix, 8);
          if (
            origFullRange !== colorFullRange ||
            colourDescPresent !== 1 ||
            origPrim !== colorPrimaries ||
            origTrc !== colorTransfer ||
            origMat !== colorMatrix
          ) {
            injectedColorVui = true;
          }
        } else {
          copyBits(3); // video_format
          copyBit(); // video_full_range_flag
          const colourDescPresent = r.readBit();
          if (colourDescPresent === 1) {
            w.writeBit(1);
            copyBits(8);
            copyBits(8);
            copyBits(8);
          } else {
            w.writeBit(0);
          }
        }
      } else if (hasColorOverride) {
        w.writeBit(1); // video_signal_type_present_flag = 1
        w.writeBits(5, 3); // video_format = unspecified
        w.writeBit(colorFullRange);
        w.writeBit(1); // colour_description_present_flag = 1
        w.writeBits(colorPrimaries, 8);
        w.writeBits(colorTransfer, 8);
        w.writeBits(colorMatrix, 8);
        injectedColorVui = true;
      } else {
        w.writeBit(0);
      }
      if (copyBit() === 1) {
        copyExpGolomb();
        copyExpGolomb();
      }
      if (copyBit() === 1) {
        copyBits(16);
        copyBits(16); // num_units_in_tick (32b)
        copyBits(16);
        copyBits(16); // time_scale (32b)
        copyBit(); // fixed_frame_rate_flag
      }
      const copyHrd = () => {
        const cpbCntMinus1 = copyExpGolomb();
        if (cpbCntMinus1 > 31) throw new Error("Invalid HRD cpb_cnt");
        if (zeroHrdBitrates) {
          r.readBits(4);
          w.writeBits(0, 4);
          r.readBits(4);
          w.writeBits(0, 4);
          for (let i = 0; i <= cpbCntMinus1; i++) {
            r.readUe();
            w.writeUe(0);
            r.readUe();
            w.writeUe(0);
            copyBit();
          }
        } else {
          copyBits(4);
          copyBits(4);
          for (let i = 0; i <= cpbCntMinus1; i++) {
            copyExpGolomb();
            copyExpGolomb();
            copyBit();
          }
        }
        copyBits(5);
        copyBits(5);
        copyBits(5);
        copyBits(5);
      };
      const nalHrd = copyBit();
      if (nalHrd === 1) copyHrd();
      const vclHrd = copyBit();
      if (vclHrd === 1) copyHrd();
      const hadHrd = nalHrd === 1 || vclHrd === 1;
      if (hadHrd) {
        copyBit(); // low_delay_hrd_flag
      }
      copyBit(); // pic_struct_present_flag
      const origRestriction = r.readBit();
      if (origRestriction === 1) {
        mvOverPic = r.readBit();
        maxBytesDenom = Math.min(16, r.readUe());
        maxBitsDenom = Math.min(16, r.readUe());
        const origMvH = r.readUe();
        const origMvV = r.readUe();
        const origMaxReorder = r.readUe();
        const origMaxDecBuf = r.readUe();
        const targetDecBuf = Math.max(1, maxNumRefFrames);
        // Only preserve original SPS untouched when BOTH `max_num_reorder_frames == 0` AND
        // `max_dec_frame_buffering` is already tight (`<= max(1, max_num_ref_frames)`), preventing
        // Qualcomm/MediaTek `MediaCodec` from allocating a 16-frame DPB buffer!
        if (
          effLevelIdc === origLevelIdc &&
          !injectedColorVui &&
          !(zeroHrdBitrates && hadHrd) &&
          origMaxReorder === 0 &&
          origMvH <= 15 &&
          origMvV <= 15 &&
          origMaxDecBuf <= targetDecBuf
        ) {
          return sps;
        }
        log2MvH = Math.min(15, origMvH);
        log2MvV = Math.min(15, origMvV);
        decBufFrames = targetDecBuf;
      }
    }

    // Write ITU-T H.264 Annex E.2.1 compliant zero-reorder VUI bitstream_restriction
    // (`log2_max_mv_length_horizontal/vertical` MUST be in 0..15; 16 overflows 16-bit DXVA2 MVs!)
    w.writeBit(1); // bitstream_restriction_flag = 1
    w.writeBit(mvOverPic);
    w.writeUe(maxBytesDenom);
    w.writeUe(maxBitsDenom);
    w.writeUe(log2MvH);
    w.writeUe(log2MvV);
    w.writeUe(0); // max_num_reorder_frames = 0 (ZERO decode reorder queue!)
    w.writeUe(decBufFrames);

    const newRbsp = w.finishRbsp();
    const escaped: number[] = [sps[0]];
    let outZeros = 0;
    for (let i = 0; i < newRbsp.byteLength; i++) {
      const b = newRbsp[i];
      if (outZeros >= 2 && b <= 0x03) {
        escaped.push(0x03);
        outZeros = 0;
      }
      escaped.push(b);
      outZeros = b === 0 ? outZeros + 1 : 0;
    }
    return new Uint8Array(escaped);
  } catch {
    return sps;
  }
}

const AVC_LEVEL_LIMITS: ReadonlyArray<readonly [number, number, number]> = [
  [0x1f, 3600, 108000],
  [0x20, 5120, 216000],
  [0x28, 8192, 245760],
  [0x2a, 8704, 522240],
  [0x32, 22080, 589824],
  [0x33, 36864, 983040],
  [0x34, 36864, 2073600],
  [0x3c, 139264, 4177920],
];

/**
 * Raises a bogus/too-low SPS `level_idc` (e.g. Android encoders emitting Level 1.0 for 1080x2400)
 * to the minimum AVC level required by the coded size and frame rate so WebCodecs never selects a
 * software path or rejects the configuration because of an impossible level. Never lowers a level.
 */
export function resolveAvcCodecLevelIdc(
  spsLevelIdc: number,
  codedW: number,
  codedH: number,
  fps = 60
): number {
  if (!(codedW > 0) || !(codedH > 0) || !(fps > 0)) return spsLevelIdc;
  const mbs = Math.ceil(codedW / 16) * Math.ceil(codedH / 16);
  const mbps = mbs * fps;
  let required = 0x3c;
  for (const [level, maxFs, maxMbps] of AVC_LEVEL_LIMITS) {
    if (maxFs >= mbs && maxMbps >= mbps) {
      required = level;
      break;
    }
  }
  return spsLevelIdc >= required ? spsLevelIdc : required;
}

export function parseH264SpsDimensions(
  sps: Uint8Array
): { width: number; height: number } | null {
  if (sps.byteLength < 4 || (sps[0] & 0x1f) !== 7) return null;
  try {
    const rbsp = new Uint8Array(sps.byteLength - 1);
    let rbspLen = 0;
    let zeroRun = 0;
    for (let i = 1; i < sps.byteLength; i++) {
      const b = sps[i];
      if (zeroRun >= 2 && b === 0x03) {
        zeroRun = 0;
        continue;
      }
      rbsp[rbspLen++] = b;
      zeroRun = b === 0 ? zeroRun + 1 : 0;
    }
    if (rbspLen < 3) return null;
    const r = new SpsBitReader(rbsp, rbspLen * 8);
    const profileIdc = r.readBits(8);
    r.readBits(8);
    r.readBits(8);
    r.readUe(); // seq_parameter_set_id
    let chromaFormatIdc = 1;
    let separateColourPlane = 0;
    if (H264_HIGH_PROFILE_IDCS.has(profileIdc)) {
      chromaFormatIdc = r.readUe();
      if (chromaFormatIdc === 3) {
        separateColourPlane = r.readBit();
      }
      r.readUe();
      r.readUe();
      r.readBit();
      if (r.readBit() === 1) {
        const listCount = chromaFormatIdc !== 3 ? 8 : 12;
        for (let i = 0; i < listCount; i++) {
          if (r.readBit() === 1) {
            const size = i < 6 ? 16 : 64;
            let lastScale = 8;
            let nextScale = 8;
            for (let j = 0; j < size; j++) {
              if (nextScale !== 0) {
                const codeNum = r.readUe();
                const deltaScale = (codeNum & 1) !== 0 ? (codeNum + 1) >> 1 : -(codeNum >>> 1);
                nextScale = (lastScale + deltaScale + 256) & 0xff;
              }
              lastScale = nextScale === 0 ? lastScale : nextScale;
            }
          }
        }
      }
    }
    r.readUe(); // log2_max_frame_num_minus4
    const pocType = r.readUe();
    if (pocType === 0) {
      r.readUe();
    } else if (pocType === 1) {
      r.readBit();
      r.readUe();
      r.readUe();
      const numCycle = r.readUe();
      if (numCycle > 255) return null;
      for (let i = 0; i < numCycle; i++) r.readUe();
    }
    r.readUe(); // max_num_ref_frames
    r.readBit(); // gaps_in_frame_num_value_allowed_flag
    const picWidthInMbsMinus1 = r.readUe();
    const picHeightInMapUnitsMinus1 = r.readUe();
    const frameMbsOnly = r.readBit();
    if (frameMbsOnly === 0) {
      r.readBit();
    }
    r.readBit(); // direct_8x8_inference_flag
    let cropLeft = 0;
    let cropRight = 0;
    let cropTop = 0;
    let cropBottom = 0;
    if (r.readBit() === 1) {
      cropLeft = r.readUe();
      cropRight = r.readUe();
      cropTop = r.readUe();
      cropBottom = r.readUe();
    }
    const chromaArrayType = separateColourPlane === 0 ? chromaFormatIdc : 0;
    let cropUnitX = 1;
    let cropUnitY = 2 - frameMbsOnly;
    if (chromaArrayType === 1) {
      cropUnitX = 2;
      cropUnitY = 2 * (2 - frameMbsOnly);
    } else if (chromaArrayType === 2) {
      cropUnitX = 2;
      cropUnitY = 2 - frameMbsOnly;
    }
    const rawW = (picWidthInMbsMinus1 + 1) * 16;
    const rawH = (2 - frameMbsOnly) * (picHeightInMapUnitsMinus1 + 1) * 16;
    const width = Math.max(1, rawW - (cropLeft + cropRight) * cropUnitX);
    const height = Math.max(1, rawH - (cropTop + cropBottom) * cropUnitY);
    return { width, height };
  } catch {
    return null;
  }
}

export function buildAvcCDecoderConfig(
  rawSps: Uint8Array,
  pps: Uint8Array,
  colorFlags?: number,
  codedW?: number,
  codedH?: number
): { avcC: Uint8Array; codec: string } {
  let effW = codedW && codedW > 0 ? codedW : 0;
  let effH = codedH && codedH > 0 ? codedH : 0;
  if (!(effW > 0 && effH > 0)) {
    const parsedDims = parseH264SpsDimensions(rawSps);
    if (parsedDims) {
      effW = parsedDims.width;
      effH = parsedDims.height;
    }
  }
  const rawLevelIdc = rawSps.length > 3 ? rawSps[3] : 0x28;
  const minLevelIdc =
    effW > 0 && effH > 0 ? resolveAvcCodecLevelIdc(rawLevelIdc, effW, effH) : rawLevelIdc;
  const sps = rewriteH264SpsForZeroLatency(rawSps, false, colorFlags, minLevelIdc);
  const profileIdc = sps.length > 1 ? sps[1] : 0x42;
  const profileCompat = sps.length > 2 ? sps[2] : 0xe0;
  const spsLevelIdc = sps.length > 3 ? sps[3] : minLevelIdc;
  const levelIdc =
    effW > 0 && effH > 0 ? resolveAvcCodecLevelIdc(spsLevelIdc, effW, effH) : spsLevelIdc;
  const codec = `avc1.${hexByte(profileIdc)}${hexByte(profileCompat)}${hexByte(levelIdc)}`;

  const spsLen = sps.byteLength;
  const ppsLen = pps.byteLength;
  const avcC = new Uint8Array(11 + spsLen + ppsLen);
  let p = 0;
  avcC[p++] = 0x01; // configurationVersion = 1
  avcC[p++] = profileIdc;
  avcC[p++] = profileCompat;
  avcC[p++] = levelIdc;
  avcC[p++] = 0xff; // 6 bits reserved (111111) + lengthSizeMinusOne = 3 (4 bytes)
  avcC[p++] = 0xe1; // 3 bits reserved (111) + numOfSequenceParameterSets = 1
  avcC[p++] = (spsLen >> 8) & 0xff;
  avcC[p++] = spsLen & 0xff;
  avcC.set(sps, p);
  p += spsLen;
  avcC[p++] = 0x01; // numOfPictureParameterSets = 1
  avcC[p++] = (ppsLen >> 8) & 0xff;
  avcC[p++] = ppsLen & 0xff;
  avcC.set(pps, p);

  return { avcC, codec };
}

function rewriteAnnexBH264StreamSps(
  annexB: Uint8Array,
  colorFlags: number | undefined,
  codedW: number,
  codedH: number
): { annexB: Uint8Array; codec: string | null; hasIdr: boolean } {
  const len = annexB.byteLength;
  const starts: number[] = [];
  const ends: number[] = [];
  let i = 0;
  let nalStart = -1;
  while (i + 2 < len) {
    if (annexB[i] === 0 && annexB[i + 1] === 0) {
      let scLen = 0;
      if (annexB[i + 2] === 1) {
        scLen = 3;
      } else if (i + 3 < len && annexB[i + 2] === 0 && annexB[i + 3] === 1) {
        scLen = 4;
      }
      if (scLen > 0) {
        if (nalStart >= 0 && i > nalStart) {
          starts.push(nalStart);
          ends.push(i);
        }
        nalStart = i + scLen;
        i += scLen;
        continue;
      }
    }
    i++;
  }
  if (nalStart >= 0 && nalStart < len) {
    starts.push(nalStart);
    ends.push(len);
  }
  let hasSps = false;
  let hasIdr = false;
  for (let idx = 0; idx < starts.length; idx++) {
    const t = annexB[starts[idx]] & 0x1f;
    if (t === 7) hasSps = true;
    else if (t === 5) hasIdr = true;
  }
  if (!hasSps) {
    return { annexB, codec: null, hasIdr };
  }
  const nals: Uint8Array[] = [];
  let totalBytes = 0;
  let codec: string | null = null;
  for (let idx = 0; idx < starts.length; idx++) {
    const s = starts[idx];
    let e = ends[idx];
    while (e > s && annexB[e - 1] === 0) e--;
    if (e <= s) continue;
    let nal = annexB.subarray(s, e);
    if ((nal[0] & 0x1f) === 7) {
      const minLevelIdc = resolveAvcCodecLevelIdc(nal[3] ?? 0x28, codedW, codedH);
      nal = rewriteH264SpsForZeroLatency(nal, false, colorFlags, minLevelIdc);
      if (nal.length >= 4) {
        codec = `avc1.${hexByte(nal[1])}${hexByte(nal[2])}${hexByte(nal[3])}`;
      }
    }
    nals.push(nal);
    totalBytes += 4 + nal.byteLength;
  }
  const out = new Uint8Array(totalBytes);
  let pos = 0;
  for (const nal of nals) {
    out[pos + 3] = 1;
    pos += 4;
    out.set(nal, pos);
    pos += nal.byteLength;
  }
  return { annexB: out, codec, hasIdr };
}

interface ParsedHevcAnnexBFrame {
  vps: Uint8Array | null;
  sps: Uint8Array | null;
  pps: Uint8Array | null;
  hvccPayload: Uint8Array | null;
  hasIdr: boolean;
}

function stripRbspHeaderBytes(nalu: Uint8Array, maxOutBytes = 32): Uint8Array {
  const out = new Uint8Array(maxOutBytes);
  let w = 0;
  let zeros = 0;
  for (let i = 2; i < nalu.byteLength && w < maxOutBytes; i++) {
    const b = nalu[i];
    if (zeros >= 2 && b === 0x03) {
      zeros = 0;
      continue;
    }
    out[w++] = b;
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return out.subarray(0, w);
}

function parseAnnexBToHevc(annexB: Uint8Array): ParsedHevcAnnexBFrame {
  const len = annexB.byteLength;
  let nalCount = 0;
  let i = 0;
  let nalStart = -1;

  while (i + 2 < len) {
    if (annexB[i] === 0 && annexB[i + 1] === 0) {
      let scLen = 0;
      if (annexB[i + 2] === 1) {
        scLen = 3;
      } else if (i + 3 < len && annexB[i + 2] === 0 && annexB[i + 3] === 1) {
        scLen = 4;
      }
      if (scLen > 0) {
        if (nalStart >= 0 && i > nalStart) {
          if (nalCount >= sharedNalStarts.length) {
            const grown = sharedNalStarts.length * 2;
            const ns = new Int32Array(grown);
            const ne = new Int32Array(grown);
            ns.set(sharedNalStarts);
            ne.set(sharedNalEnds);
            sharedNalStarts = ns;
            sharedNalEnds = ne;
            sharedSliceIdxs = new Int32Array(grown);
          }
          sharedNalStarts[nalCount] = nalStart;
          sharedNalEnds[nalCount] = i;
          nalCount++;
        }
        nalStart = i + scLen;
        i += scLen;
        continue;
      }
    }
    i++;
  }
  if (nalStart >= 0 && nalStart < len) {
    if (nalCount >= sharedNalStarts.length) {
      const grown = sharedNalStarts.length * 2;
      const ns = new Int32Array(grown);
      const ne = new Int32Array(grown);
      ns.set(sharedNalStarts);
      ne.set(sharedNalEnds);
      sharedNalStarts = ns;
      sharedNalEnds = ne;
      sharedSliceIdxs = new Int32Array(grown);
    }
    sharedNalStarts[nalCount] = nalStart;
    sharedNalEnds[nalCount] = len;
    nalCount++;
  }

  let vps: Uint8Array | null = null;
  let sps: Uint8Array | null = null;
  let pps: Uint8Array | null = null;
  let hasIdr = false;
  let totalSliceBytes = 0;
  let sliceCount = 0;

  for (let idx = 0; idx < nalCount; idx++) {
    const s = sharedNalStarts[idx];
    let end = sharedNalEnds[idx];
    while (end > s && annexB[end - 1] === 0) {
      end--;
    }
    sharedNalEnds[idx] = end;
    const naluLen = end - s;
    if (naluLen < 2) continue;
    const nalType = (annexB[s] >> 1) & 0x3f;
    if (nalType === 32) {
      vps = annexB.subarray(s, end);
    } else if (nalType === 33) {
      sps = annexB.subarray(s, end);
    } else if (nalType === 34) {
      pps = annexB.subarray(s, end);
    } else if (nalType === 35) {
      // Skip HEVC AUD in length-prefixed hvc1/hev1 mode
    } else {
      if (nalType >= 16 && nalType <= 21) {
        hasIdr = true;
      }
      sharedSliceIdxs[sliceCount++] = idx;
      totalSliceBytes += 4 + naluLen;
    }
  }

  if (totalSliceBytes === 0) {
    return { vps, sps, pps, hvccPayload: null, hasIdr };
  }

  if (totalSliceBytes > sharedAvccScratch.byteLength) {
    let nextCap = sharedAvccScratch.byteLength * 2;
    while (nextCap < totalSliceBytes) nextCap *= 2;
    sharedAvccScratch = new Uint8Array(nextCap);
    sharedAvccView = new DataView(sharedAvccScratch.buffer);
  }

  let pos = 0;
  for (let k = 0; k < sliceCount; k++) {
    const idx = sharedSliceIdxs[k];
    const s = sharedNalStarts[idx];
    const e = sharedNalEnds[idx];
    const naluLen = e - s;
    sharedAvccView.setUint32(pos, naluLen, false);
    pos += 4;
    sharedAvccScratch.set(annexB.subarray(s, e), pos);
    pos += naluLen;
  }

  return { vps, sps, pps, hvccPayload: sharedAvccScratch.subarray(0, totalSliceBytes), hasIdr };
}

function stripHevcRbsp(nalu: Uint8Array): { rbsp: Uint8Array; maxBits: number } | null {
  if (nalu.byteLength < 4) return null;
  const rbsp = new Uint8Array(nalu.byteLength - 2);
  let rbspLen = 0;
  let zeroRun = 0;
  for (let i = 2; i < nalu.byteLength; i++) {
    const b = nalu[i];
    if (zeroRun >= 2 && b === 0x03) {
      zeroRun = 0;
      continue;
    }
    rbsp[rbspLen++] = b;
    zeroRun = b === 0 ? zeroRun + 1 : 0;
  }
  while (rbspLen > 0 && rbsp[rbspLen - 1] === 0) {
    rbspLen--;
  }
  if (rbspLen < 2) return null;
  const lastByte = rbsp[rbspLen - 1];
  let stopBitFromLsb = 0;
  while (stopBitFromLsb < 8 && ((lastByte >>> stopBitFromLsb) & 1) === 0) {
    stopBitFromLsb++;
  }
  const maxBits = rbspLen * 8 - (stopBitFromLsb + 1);
  if (maxBits < 8) return null;
  return { rbsp, maxBits };
}

function escapeHevcNal(header0: number, header1: number, rbsp: Uint8Array): Uint8Array {
  const escaped: number[] = [header0, header1];
  let outZeros = 0;
  for (let i = 0; i < rbsp.byteLength; i++) {
    const b = rbsp[i];
    if (outZeros >= 2 && b <= 0x03) {
      escaped.push(0x03);
      outZeros = 0;
    }
    escaped.push(b);
    outZeros = b === 0 ? outZeros + 1 : 0;
  }
  return new Uint8Array(escaped);
}

function copyHevcProfileTierLevel(
  r: SpsBitReader,
  w: SpsBitWriter,
  profilePresentFlag: boolean,
  maxSubLayersMinus1: number,
  normalizeTier: boolean
): void {
  if (profilePresentFlag) {
    w.writeBits(r.readBits(2), 2); // general_profile_space
    const tierFlag = r.readBit(); // general_tier_flag
    w.writeBit(normalizeTier ? 0 : tierFlag);
    w.writeBits(r.readBits(5), 5); // general_profile_idc
    w.writeBits(r.readBits(16), 16);
    w.writeBits(r.readBits(16), 16); // general_profile_compatibility_flag[0..31]
    w.writeBits(r.readBits(16), 16);
    w.writeBits(r.readBits(16), 16);
    w.writeBits(r.readBits(16), 16); // 48-bit general constraint flags
  }
  w.writeBits(r.readBits(8), 8); // general_level_idc

  const subLayerProfilePresent: number[] = [];
  const subLayerLevelPresent: number[] = [];
  for (let i = 0; i < maxSubLayersMinus1; i++) {
    const pp = r.readBit();
    const lp = r.readBit();
    w.writeBit(pp);
    w.writeBit(lp);
    subLayerProfilePresent.push(pp);
    subLayerLevelPresent.push(lp);
  }
  if (maxSubLayersMinus1 > 0) {
    for (let i = maxSubLayersMinus1; i < 8; i++) {
      w.writeBits(r.readBits(2), 2); // reserved_zero_2bits
    }
  }
  for (let i = 0; i < maxSubLayersMinus1; i++) {
    if (subLayerProfilePresent[i] === 1) {
      w.writeBits(r.readBits(2), 2); // sub_layer_profile_space
      const subTier = r.readBit(); // sub_layer_tier_flag
      w.writeBit(normalizeTier ? 0 : subTier);
      w.writeBits(r.readBits(5), 5); // sub_layer_profile_idc
      w.writeBits(r.readBits(16), 16);
      w.writeBits(r.readBits(16), 16);
      w.writeBits(r.readBits(16), 16);
      w.writeBits(r.readBits(16), 16);
      w.writeBits(r.readBits(16), 16); // total 88 bits
    }
    if (subLayerLevelPresent[i] === 1) {
      w.writeBits(r.readBits(8), 8);
    }
  }
}

function skipHevcHrdParameters(
  r: SpsBitReader,
  commonInfPresentFlag: boolean,
  maxNumSubLayersMinus1: number
): void {
  let nalHrdPresent = 0;
  let vclHrdPresent = 0;
  let subPicHrdPresent = 0;
  if (commonInfPresentFlag) {
    nalHrdPresent = r.readBit();
    vclHrdPresent = r.readBit();
    if (nalHrdPresent === 1 || vclHrdPresent === 1) {
      subPicHrdPresent = r.readBit();
      if (subPicHrdPresent === 1) {
        r.readBits(8); // tick_divisor_minus2
        r.readBits(5); // du_cpb_removal_delay_increment_length_minus1
        r.readBit(); // sub_pic_cpb_params_in_pic_timing_sei_flag
        r.readBits(5); // dpb_output_delay_du_length_minus1
      }
      r.readBits(4); // bit_rate_scale
      r.readBits(4); // cpb_size_scale
      if (subPicHrdPresent === 1) {
        r.readBits(4); // cpb_size_du_scale
      }
      r.readBits(5); // initial_cpb_removal_delay_length_minus1
      r.readBits(5); // au_cpb_removal_delay_length_minus1
      r.readBits(5); // dpb_output_delay_length_minus1
    }
  }
  const skipSubLayerHrd = (cpbCnt: number) => {
    for (let j = 0; j < cpbCnt; j++) {
      r.readUe(); // bit_rate_value_minus1
      r.readUe(); // cpb_size_value_minus1
      if (subPicHrdPresent === 1) {
        r.readUe(); // cpb_size_du_value_minus1
        r.readUe(); // bit_rate_du_value_minus1
      }
      r.readBit(); // cbr_flag
    }
  };
  for (let i = 0; i <= maxNumSubLayersMinus1; i++) {
    const fixedPicRateGeneral = r.readBit();
    const fixedPicRateWithinCvs = fixedPicRateGeneral === 1 ? 1 : r.readBit();
    let lowDelayHrd = 0;
    if (fixedPicRateWithinCvs === 1) {
      r.readUe(); // elemental_duration_in_tc_minus1
    } else {
      lowDelayHrd = r.readBit();
    }
    let cpbCnt = 1;
    if (lowDelayHrd === 0) {
      const cpbCntMinus1 = r.readUe();
      if (cpbCntMinus1 > 31) {
        throw new Error("Invalid HEVC HRD cpb_cnt_minus1");
      }
      cpbCnt = cpbCntMinus1 + 1;
    }
    if (nalHrdPresent === 1) skipSubLayerHrd(cpbCnt);
    if (vclHrdPresent === 1) skipSubLayerHrd(cpbCnt);
  }
}

/**
 * Produces a canonical structural signature for an HEVC VPS (NAL 32) or SPS (NAL 33)
 * so non-structural encoder updates from Windows HEVC MFT (e.g. `general_tier_flag` `H`↔`L`
 * flips, `vps_timing_info_present_flag` / `vui_hrd_parameters` dynamic bitrate/CPB updates)
 * do NOT trigger unnecessary WebCodecs `VideoDecoder` teardown/reconfigure storms.
 *
 * Structural fields (resolution, cropping, profile, level, chroma format, bit depth, DPB/POC,
 * short/long-term ref pic sets, VUI color primaries/transfer/matrix, bitstream restrictions)
 * are preserved verbatim.
 */
export function normalizeHevcStructuralParamSet(
  nalType: 32 | 33,
  rawNal: Uint8Array
): Uint8Array {
  if (rawNal.byteLength < 6 || ((rawNal[0] >> 1) & 0x3f) !== nalType) {
    return rawNal;
  }
  try {
    const stripped = stripHevcRbsp(rawNal);
    if (!stripped) return rawNal;
    const { rbsp, maxBits } = stripped;
    if (maxBits < 32) return rawNal;

    const r = new SpsBitReader(rbsp, maxBits);
    const w = new SpsBitWriter();
    const copyBit = (): number => {
      const b = r.readBit();
      w.writeBit(b);
      return b;
    };
    const copyBits = (n: number): number => {
      const v = r.readBits(n);
      w.writeBits(v, n);
      return v;
    };
    const copyExpGolomb = (): number => {
      const v = r.readUe();
      w.writeUe(v);
      return v;
    };

    if (nalType === 32) {
      // ITU-T H.265 §7.3.2.1 video_parameter_set_rbsp()
      copyBits(4); // vps_video_parameter_set_id
      copyBit(); // vps_base_layer_internal_flag
      copyBit(); // vps_base_layer_available_flag
      copyBits(6); // vps_max_layers_minus1
      const maxSubLayersMinus1 = copyBits(3);
      if (maxSubLayersMinus1 > 6) return rawNal;
      copyBit(); // vps_temporal_id_nesting_flag
      copyBits(16); // vps_reserved_0xffff_16bits

      copyHevcProfileTierLevel(r, w, true, maxSubLayersMinus1, true);

      const subLayerOrderingPresent = copyBit();
      for (
        let i = subLayerOrderingPresent === 1 ? 0 : maxSubLayersMinus1;
        i <= maxSubLayersMinus1;
        i++
      ) {
        copyExpGolomb(); // vps_max_dec_pic_buffering_minus1[i]
        copyExpGolomb(); // vps_max_num_reorder_pics[i]
        copyExpGolomb(); // vps_max_latency_increase_plus1[i]
      }
      const maxLayerId = copyBits(6);
      const numLayerSetsMinus1 = copyExpGolomb();
      if (numLayerSetsMinus1 > 1023) return rawNal;
      for (let i = 1; i <= numLayerSetsMinus1; i++) {
        for (let j = 0; j <= maxLayerId; j++) {
          copyBit(); // layer_id_included_flag[i][j]
        }
      }
      // Strip dynamic VPS timing info & HRD bitrate/CPB sub-blocks completely.
      w.writeBit(0); // vps_timing_info_present_flag = 0
      w.writeBit(0); // vps_extension_flag = 0
      return escapeHevcNal(rawNal[0], rawNal[1], w.finishRbsp());
    }

    // ITU-T H.265 §7.3.2.2.1 seq_parameter_set_rbsp()
    copyBits(4); // sps_video_parameter_set_id
    const maxSubLayersMinus1 = copyBits(3);
    if (maxSubLayersMinus1 > 6) return rawNal;
    copyBit(); // sps_temporal_id_nesting_flag

    copyHevcProfileTierLevel(r, w, true, maxSubLayersMinus1, true);

    copyExpGolomb(); // sps_seq_parameter_set_id
    const chromaFormatIdc = copyExpGolomb();
    if (chromaFormatIdc === 3) {
      copyBit(); // separate_colour_plane_flag
    }
    copyExpGolomb(); // pic_width_in_luma_samples
    copyExpGolomb(); // pic_height_in_luma_samples
    if (copyBit() === 1) {
      copyExpGolomb();
      copyExpGolomb();
      copyExpGolomb();
      copyExpGolomb();
    }
    copyExpGolomb(); // bit_depth_luma_minus8
    copyExpGolomb(); // bit_depth_chroma_minus8
    const log2MaxPocLsbMinus4 = copyExpGolomb();
    if (log2MaxPocLsbMinus4 > 12) return rawNal;

    const subLayerOrderingPresent = copyBit();
    for (
      let i = subLayerOrderingPresent === 1 ? 0 : maxSubLayersMinus1;
      i <= maxSubLayersMinus1;
      i++
    ) {
      copyExpGolomb(); // sps_max_dec_pic_buffering_minus1
      copyExpGolomb(); // sps_max_num_reorder_pics
      copyExpGolomb(); // sps_max_latency_increase_plus1
    }

    copyExpGolomb(); // log2_min_luma_coding_block_size_minus3
    copyExpGolomb(); // log2_diff_max_min_luma_coding_block_size
    copyExpGolomb(); // log2_min_luma_transform_block_size_minus2
    copyExpGolomb(); // log2_diff_max_min_luma_transform_block_size
    copyExpGolomb(); // max_transform_hierarchy_depth_inter
    copyExpGolomb(); // max_transform_hierarchy_depth_intra

    if (copyBit() === 1) {
      if (copyBit() === 1) {
        for (let sizeId = 0; sizeId < 4; sizeId++) {
          const step = sizeId === 3 ? 3 : 1;
          for (let matrixId = 0; matrixId < 6; matrixId += step) {
            if (copyBit() === 0) {
              copyExpGolomb();
            } else {
              const coefNum = Math.min(64, 1 << (4 + (sizeId << 1)));
              if (sizeId > 1) {
                copyExpGolomb();
              }
              for (let k = 0; k < coefNum; k++) {
                copyExpGolomb();
              }
            }
          }
        }
      }
    }

    copyBit(); // amp_enabled_flag
    copyBit(); // sample_adaptive_offset_enabled_flag
    if (copyBit() === 1) {
      copyBits(4); // pcm_sample_bit_depth_luma_minus1
      copyBits(4); // pcm_sample_bit_depth_chroma_minus1
      copyExpGolomb(); // log2_min_pcm_luma_coding_block_size_minus3
      copyExpGolomb(); // log2_diff_max_min_pcm_luma_coding_block_size
      copyBit(); // pcm_loop_filter_disabled_flag
    }

    const numStRps = copyExpGolomb();
    if (numStRps > 64) return rawNal;
    const numDeltaPocs = new Int32Array(65);
    for (let idx = 0; idx < numStRps; idx++) {
      const interPred = idx !== 0 ? copyBit() : 0;
      if (interPred === 1) {
        const refIdx = idx - 1;
        copyBit(); // delta_rps_sign
        copyExpGolomb(); // abs_delta_rps_minus1
        let nextCount = 0;
        const refCount = numDeltaPocs[refIdx];
        for (let j = 0; j <= refCount; j++) {
          const used = copyBit();
          const useDelta = used === 1 ? 1 : copyBit();
          if (useDelta === 1) nextCount++;
        }
        if (nextCount > 32) return rawNal;
        numDeltaPocs[idx] = nextCount;
      } else {
        const neg = copyExpGolomb();
        const pos = copyExpGolomb();
        if (neg + pos > 32) return rawNal;
        numDeltaPocs[idx] = neg + pos;
        for (let j = 0; j < neg; j++) {
          copyExpGolomb();
          copyBit();
        }
        for (let j = 0; j < pos; j++) {
          copyExpGolomb();
          copyBit();
        }
      }
    }

    if (copyBit() === 1) {
      const numLt = copyExpGolomb();
      if (numLt > 32) return rawNal;
      for (let i = 0; i < numLt; i++) {
        copyBits(log2MaxPocLsbMinus4 + 4);
        copyBit();
      }
    }

    copyBit(); // sps_temporal_mvp_enabled_flag
    copyBit(); // strong_intra_smoothing_enabled_flag

    if (r.remainingBits() > 0 && copyBit() === 1) {
      // vui_parameters(maxSubLayersMinus1)
      if (copyBit() === 1) {
        const arIdc = copyBits(8);
        if (arIdc === 255) {
          copyBits(16);
          copyBits(16);
        }
      }
      if (copyBit() === 1) {
        copyBit(); // overscan_appropriate_flag
      }
      if (copyBit() === 1) {
        copyBits(3); // video_format
        copyBit(); // video_full_range_flag
        if (copyBit() === 1) {
          copyBits(8); // colour_primaries
          copyBits(8); // transfer_characteristics
          copyBits(8); // matrix_coeffs
        }
      }
      if (copyBit() === 1) {
        copyExpGolomb(); // chroma_sample_loc_type_top_field
        copyExpGolomb(); // chroma_sample_loc_type_bottom_field
      }
      copyBit(); // neutral_chroma_indication_flag
      copyBit(); // field_seq_flag
      copyBit(); // frame_field_info_present_flag
      if (copyBit() === 1) {
        copyExpGolomb();
        copyExpGolomb();
        copyExpGolomb();
        copyExpGolomb();
      }
      // Strip dynamic VUI timing & HRD bitrate/CPB sub-blocks while preserving bitstream restrictions.
      const origTimingPresent = r.readBit();
      w.writeBit(0); // vui_timing_info_present_flag = 0
      if (origTimingPresent === 1) {
        r.readBits(16);
        r.readBits(16); // vui_num_units_in_tick
        r.readBits(16);
        r.readBits(16); // vui_time_scale
        if (r.readBit() === 1) {
          // vui_poc_proportional_to_timing_flag
          r.readUe(); // vui_num_ticks_poc_diff_one_minus1
        }
        if (r.readBit() === 1) {
          // vui_hrd_parameters_present_flag
          skipHevcHrdParameters(r, true, maxSubLayersMinus1);
        }
      }
      if (r.remainingBits() > 0 && copyBit() === 1) {
        // bitstream_restriction_flag
        copyBit(); // tiles_fixed_structure_flag
        copyBit(); // motion_vectors_over_pic_boundaries_flag
        copyBit(); // restricted_ref_pic_lists_flag
        copyExpGolomb(); // min_spatial_segmentation_idc
        copyExpGolomb(); // max_bytes_per_pic_denom
        copyExpGolomb(); // max_bits_per_min_cu_denom
        copyExpGolomb(); // log2_max_mv_length_horizontal
        copyExpGolomb(); // log2_max_mv_length_vertical
      }
    }

    while (r.remainingBits() > 0) {
      copyBit();
    }

    return escapeHevcNal(rawNal[0], rawNal[1], w.finishRbsp());
  } catch {
    return rawNal;
  }
}

export function areHevcStructuralParamsEqual(
  nalType: 32 | 33,
  a: Uint8Array | null,
  b: Uint8Array | null
): boolean {
  if (!a || !b) return a === b;
  if (arraysEqual(a, b)) return true;
  return arraysEqual(
    normalizeHevcStructuralParamSet(nalType, a),
    normalizeHevcStructuralParamSet(nalType, b)
  );
}

/**
 * Rewrites an HEVC (H.265) SPS NAL unit's VUI color metadata for KuKu-GFX hybrid compositing
 * (ITU-T H.265 §7.3.2.2.1 & Annex E.2.1) so SDR desktop streams advertise `IEC 61966-2-1` sRGB
 * transfer (`transfer_characteristics = 13`) matching lossless `kuku-tile` patches.
 * Returns `sps` untouched when `colorFlags === undefined` (`ClassicVideo`).
 */
export function rewriteHevcSpsForHybridColor(
  sps: Uint8Array,
  colorFlags?: number
): Uint8Array {
  if (colorFlags === undefined) return sps;
  if (sps.byteLength < 6 || ((sps[0] >> 1) & 0x3f) !== 33) return sps;
  try {
    // Strip 00 00 03 emulation prevention bytes after 2-byte HEVC NAL header
    const rbsp = new Uint8Array(sps.byteLength - 2);
    let rbspLen = 0;
    let zeroRun = 0;
    for (let i = 2; i < sps.byteLength; i++) {
      const b = sps[i];
      if (zeroRun >= 2 && b === 0x03) {
        zeroRun = 0;
        continue;
      }
      rbsp[rbspLen++] = b;
      zeroRun = b === 0 ? zeroRun + 1 : 0;
    }
    while (rbspLen > 0 && rbsp[rbspLen - 1] === 0) {
      rbspLen--;
    }
    if (rbspLen < 4) return sps;
    const lastByte = rbsp[rbspLen - 1];
    let stopBitFromLsb = 0;
    while (stopBitFromLsb < 8 && ((lastByte >>> stopBitFromLsb) & 1) === 0) {
      stopBitFromLsb++;
    }
    const maxBits = rbspLen * 8 - (stopBitFromLsb + 1);
    if (maxBits < 32) return sps;

    const r = new SpsBitReader(rbsp, maxBits);
    const w = new SpsBitWriter();
    const copyBit = (): number => {
      const b = r.readBit();
      w.writeBit(b);
      return b;
    };
    const copyBits = (n: number): number => {
      const v = r.readBits(n);
      w.writeBits(v, n);
      return v;
    };
    const copyExpGolomb = (): number => {
      const v = r.readUe();
      w.writeUe(v);
      return v;
    };

    copyBits(4); // sps_video_parameter_set_id
    const maxSubLayersMinus1 = copyBits(3);
    if (maxSubLayersMinus1 > 6) return sps;
    copyBit(); // sps_temporal_id_nesting_flag

    // profile_tier_level(1, maxSubLayersMinus1)
    copyBits(16);
    copyBits(16); // general_profile_space/tier/idc + compat part
    copyBits(16);
    copyBits(16); // general_profile_compatibility_flag + constraint part
    copyBits(16);
    copyBits(16); // constraint tail + general_level_idc (total 96 bits)
    const subLayerProfilePresent: number[] = [];
    const subLayerLevelPresent: number[] = [];
    for (let i = 0; i < maxSubLayersMinus1; i++) {
      subLayerProfilePresent.push(copyBit());
      subLayerLevelPresent.push(copyBit());
    }
    if (maxSubLayersMinus1 > 0) {
      for (let i = maxSubLayersMinus1; i < 8; i++) {
        copyBits(2); // reserved_zero_2bits
      }
    }
    for (let i = 0; i < maxSubLayersMinus1; i++) {
      if (subLayerProfilePresent[i] === 1) {
        copyBits(16);
        copyBits(16);
        copyBits(16);
        copyBits(16);
        copyBits(16);
        copyBits(8); // 88 bits
      }
      if (subLayerLevelPresent[i] === 1) {
        copyBits(8);
      }
    }

    copyExpGolomb(); // sps_seq_parameter_set_id
    const chromaFormatIdc = copyExpGolomb();
    if (chromaFormatIdc === 3) {
      copyBit(); // separate_colour_plane_flag
    }
    copyExpGolomb(); // pic_width_in_luma_samples
    copyExpGolomb(); // pic_height_in_luma_samples
    if (copyBit() === 1) {
      // conformance_window_flag
      copyExpGolomb();
      copyExpGolomb();
      copyExpGolomb();
      copyExpGolomb();
    }
    copyExpGolomb(); // bit_depth_luma_minus8
    copyExpGolomb(); // bit_depth_chroma_minus8
    const log2MaxPocLsbMinus4 = copyExpGolomb();
    if (log2MaxPocLsbMinus4 > 12) return sps;

    const subLayerOrderingPresent = copyBit();
    for (
      let i = subLayerOrderingPresent === 1 ? 0 : maxSubLayersMinus1;
      i <= maxSubLayersMinus1;
      i++
    ) {
      copyExpGolomb(); // sps_max_dec_pic_buffering_minus1
      copyExpGolomb(); // sps_max_num_reorder_pics
      copyExpGolomb(); // sps_max_latency_increase_plus1
    }

    copyExpGolomb(); // log2_min_luma_coding_block_size_minus3
    copyExpGolomb(); // log2_diff_max_min_luma_coding_block_size
    copyExpGolomb(); // log2_min_luma_transform_block_size_minus2
    copyExpGolomb(); // log2_diff_max_min_luma_transform_block_size
    copyExpGolomb(); // max_transform_hierarchy_depth_inter
    copyExpGolomb(); // max_transform_hierarchy_depth_intra

    if (copyBit() === 1) {
      // scaling_list_enabled_flag
      if (copyBit() === 1) {
        // sps_scaling_list_data_present_flag
        for (let sizeId = 0; sizeId < 4; sizeId++) {
          const step = sizeId === 3 ? 3 : 1;
          for (let matrixId = 0; matrixId < 6; matrixId += step) {
            if (copyBit() === 0) {
              copyExpGolomb(); // scaling_list_pred_matrix_id_delta
            } else {
              const coefNum = Math.min(64, 1 << (4 + (sizeId << 1)));
              if (sizeId > 1) {
                copyExpGolomb(); // scaling_list_dc_coef_minus8 (se)
              }
              for (let k = 0; k < coefNum; k++) {
                copyExpGolomb(); // scaling_list_delta_coef (se)
              }
            }
          }
        }
      }
    }

    copyBit(); // amp_enabled_flag
    copyBit(); // sample_adaptive_offset_enabled_flag
    if (copyBit() === 1) {
      // pcm_enabled_flag
      copyBits(4); // pcm_sample_bit_depth_luma_minus1
      copyBits(4); // pcm_sample_bit_depth_chroma_minus1
      copyExpGolomb(); // log2_min_pcm_luma_coding_block_size_minus3
      copyExpGolomb(); // log2_diff_max_min_pcm_luma_coding_block_size
      copyBit(); // pcm_loop_filter_disabled_flag
    }

    const numStRps = copyExpGolomb();
    if (numStRps > 64) return sps;
    const numDeltaPocs = new Int32Array(65);
    for (let idx = 0; idx < numStRps; idx++) {
      const interPred = idx !== 0 ? copyBit() : 0;
      if (interPred === 1) {
        // idx < numStRps so delta_idx_minus1 is absent (ITU-T H.265 §7.3.7), refIdx = idx - 1
        const refIdx = idx - 1;
        copyBit(); // delta_rps_sign
        copyExpGolomb(); // abs_delta_rps_minus1
        let nextCount = 0;
        const refCount = numDeltaPocs[refIdx];
        for (let j = 0; j <= refCount; j++) {
          const used = copyBit();
          const useDelta = used === 1 ? 1 : copyBit();
          if (useDelta === 1) nextCount++;
        }
        if (nextCount > 32) return sps;
        numDeltaPocs[idx] = nextCount;
      } else {
        const neg = copyExpGolomb();
        const pos = copyExpGolomb();
        if (neg + pos > 32) return sps;
        numDeltaPocs[idx] = neg + pos;
        for (let j = 0; j < neg; j++) {
          copyExpGolomb(); // delta_poc_s0_minus1
          copyBit(); // used_by_curr_pic_s0_flag
        }
        for (let j = 0; j < pos; j++) {
          copyExpGolomb(); // delta_poc_s1_minus1
          copyBit(); // used_by_curr_pic_s1_flag
        }
      }
    }

    if (copyBit() === 1) {
      // long_term_ref_pics_present_flag
      const numLt = copyExpGolomb();
      if (numLt > 32) return sps;
      for (let i = 0; i < numLt; i++) {
        copyBits(log2MaxPocLsbMinus4 + 4);
        copyBit();
      }
    }

    copyBit(); // sps_temporal_mvp_enabled_flag
    copyBit(); // strong_intra_smoothing_enabled_flag

    const colorFullRange = colorFlags & 1;
    const colorMatrixCode = (colorFlags >> 1) & 3;
    const [colorPrimaries, colorTransfer, colorMatrix] =
      colorMatrixCode === 1
        ? [6, 13, 6]
        : colorMatrixCode === 2
        ? [9, 13, 9]
        : [1, 13, 1];

    const vuiPresent = r.readBit();
    w.writeBit(1); // Force vui_parameters_present_flag = 1
    if (vuiPresent === 0) {
      w.writeBit(0); // aspect_ratio_info_present_flag
      w.writeBit(0); // overscan_info_present_flag
      w.writeBit(1); // video_signal_type_present_flag
      w.writeBits(5, 3); // video_format = unspecified
      w.writeBit(colorFullRange);
      w.writeBit(1); // colour_description_present_flag
      w.writeBits(colorPrimaries, 8);
      w.writeBits(colorTransfer, 8);
      w.writeBits(colorMatrix, 8);
      // chroma_loc=0, neutral_chroma=0, field_seq=0, frame_field_info=0,
      // default_display_window=0, vui_timing_info=0, bitstream_restriction=0
      w.writeBits(0, 7);
    } else {
      if (copyBit() === 1) {
        const arIdc = copyBits(8);
        if (arIdc === 255) {
          copyBits(16);
          copyBits(16);
        }
      }
      if (copyBit() === 1) {
        copyBit(); // overscan_appropriate_flag
      }
      const vsPresent = r.readBit();
      let vFmt = 5;
      if (vsPresent === 1) {
        vFmt = r.readBits(3);
        r.readBit(); // orig video_full_range_flag
        if (r.readBit() === 1) {
          // orig colour_description_present_flag
          r.readBits(8);
          r.readBits(8);
          r.readBits(8);
        }
      }
      w.writeBit(1); // video_signal_type_present_flag = 1
      w.writeBits(vFmt, 3);
      w.writeBit(colorFullRange);
      w.writeBit(1); // colour_description_present_flag = 1
      w.writeBits(colorPrimaries, 8);
      w.writeBits(colorTransfer, 8);
      w.writeBits(colorMatrix, 8);
    }

    while (r.remainingBits() > 0) {
      copyBit();
    }

    const newRbsp = w.finishRbsp();
    const escaped: number[] = [sps[0], sps[1]];
    let outZeros = 0;
    for (let i = 0; i < newRbsp.byteLength; i++) {
      const b = newRbsp[i];
      if (outZeros >= 2 && b <= 0x03) {
        escaped.push(0x03);
        outZeros = 0;
      }
      escaped.push(b);
      outZeros = b === 0 ? outZeros + 1 : 0;
    }
    return new Uint8Array(escaped);
  } catch {
    return sps;
  }
}

export function minHevcLevelIdcForResolution(width: number, height: number): number {
  const pixels = Math.max(0, width || 0) * Math.max(0, height || 0);
  if (pixels <= 552_960) return 90; // Level 3.0
  if (pixels <= 983_040) return 93; // Level 3.1
  if (pixels <= 2_228_224) return 120; // Level 4.0
  if (pixels <= 8_912_896) return 150; // Level 5.0
  return 153; // Level 5.1
}

export function buildHvcCDecoderConfig(
  vps: Uint8Array,
  rawSps: Uint8Array,
  pps: Uint8Array,
  colorFlags?: number,
  targetWidth?: number,
  targetHeight?: number
): { hvcC: Uint8Array; codec: string } {
  const sps = rewriteHevcSpsForHybridColor(rawSps, colorFlags);
  const rbsp = stripRbspHeaderBytes(sps, 24);
  const maxSubLayersMinus1 = rbsp.length > 0 ? (rbsp[0] >> 1) & 0x07 : 0;
  const temporalIdNested = rbsp.length > 0 ? rbsp[0] & 0x01 : 1;
  const ptlByte0 = rbsp.length > 1 ? rbsp[1] : 0x01; // general_profile_space/tier/idc
  const profileIdc = ptlByte0 & 0x1f || 1;
  const tierChar = (ptlByte0 & 0x20) !== 0 ? "H" : "L";
  const compat =
    rbsp.length >= 6
      ? rbsp.subarray(2, 6)
      : new Uint8Array([0x60, 0x00, 0x00, 0x00]);
  const constraints =
    rbsp.length >= 12
      ? rbsp.subarray(6, 12)
      : new Uint8Array([0xb0, 0x00, 0x00, 0x00, 0x00, 0x00]);
  const rawLevelIdc = rbsp.length >= 13 && rbsp[12] > 0 ? rbsp[12] : 120;
  const levelIdc =
    targetWidth !== undefined &&
    targetHeight !== undefined &&
    targetWidth > 0 &&
    targetHeight > 0
      ? Math.max(rawLevelIdc, minHevcLevelIdcForResolution(targetWidth, targetHeight))
      : rawLevelIdc;

  const codec = `hvc1.${profileIdc}.6.${tierChar}${levelIdc}.B0`;
  const arrays: Array<{ type: number; data: Uint8Array }> = [
    { type: 32, data: vps },
    { type: 33, data: sps },
    { type: 34, data: pps },
  ];

  let totalLen = 23;
  for (const arr of arrays) {
    totalLen += 5 + arr.data.byteLength;
  }
  const hvcC = new Uint8Array(totalLen);
  let p = 0;
  hvcC[p++] = 1; // configurationVersion = 1
  hvcC[p++] = ptlByte0;
  hvcC.set(compat, p);
  p += 4;
  hvcC.set(constraints, p);
  p += 6;
  hvcC[p++] = levelIdc;
  hvcC[p++] = 0xf0; // min_spatial_segmentation_idc = 0
  hvcC[p++] = 0x00;
  hvcC[p++] = 0xfc; // parallelismType = 0
  hvcC[p++] = 0xfd; // chromaFormat = 1 (4:2:0)
  hvcC[p++] = 0xf8; // bitDepthLumaMinus8 = 0
  hvcC[p++] = 0xf8; // bitDepthChromaMinus8 = 0
  hvcC[p++] = 0x00; // avgFrameRate = 0
  hvcC[p++] = 0x00;
  hvcC[p++] = (((maxSubLayersMinus1 + 1) & 0x07) << 3) | ((temporalIdNested & 1) << 2) | 0x03;
  hvcC[p++] = arrays.length;

  for (const arr of arrays) {
    const nLen = arr.data.byteLength;
    hvcC[p++] = 0x80 | (arr.type & 0x3f);
    hvcC[p++] = 0x00;
    hvcC[p++] = 0x01; // numNalus = 1
    hvcC[p++] = (nLen >> 8) & 0xff;
    hvcC[p++] = nLen & 0xff;
    hvcC.set(arr.data, p);
    p += nLen;
  }

  return { hvcC, codec };
}

export type ActiveVideoCodecKind = "h264" | "hevc" | "av1" | "vp9";

export class HardwareH264StreamDecoder {
  private fallbackCodec: string;
  private hevcFallbackCodec: string | null;
  private av1FallbackCodec: string | null = null;
  private vp9FallbackCodec: string | null = null;
  private hardwareAcceleration: HardwareAcceleration;
  private initialHardwareAcceleration: HardwareAcceleration;
  private decoderMode: VideoDecoderMode = "auto";
  private swFallbackPixels = 0;
  private decoder: VideoDecoder | null = null;
  private configuredW = 0;
  private configuredH = 0;
  private configuredHevc = false;
  private configuredCodecKind: ActiveVideoCodecKind = "h264";
  private activeAvcC: Uint8Array | null = null;
  private cachedAvcC: Uint8Array | null = null;
  private cachedCodec = "";
  private lastSps: Uint8Array | null = null;
  private lastStructuralSps: Uint8Array | null = null;
  private lastPps: Uint8Array | null = null;
  private cachedHvcC: Uint8Array | null = null;
  private cachedHevcCodec: string | null = "";
  private lastHevcVps: Uint8Array | null = null;
  private lastHevcSps: Uint8Array | null = null;
  private lastStructuralHevcVps: Uint8Array | null = null;
  private lastStructuralHevcSps: Uint8Array | null = null;
  private lastHevcPps: Uint8Array | null = null;
  private useAnnexBFallback = false;
  private waitingForKey = true;
  private lastFedSeq = 0;
  private nextChunkPts = 0;
  private lastKeyframeReqAt = 0;
  private keyframeReqBackoffMs = 250;
  private errorCount = 0;
  private hevcErrorCount = 0;
  private av1ErrorCount = 0;
  private vp9ErrorCount = 0;
  private hevcDisabled = false;
  private av1Disabled = false;
  private vp9Disabled = false;
  private lastReportedCodecKind: ActiveVideoCodecKind | null = null;
  private hasDecodedAnyFrame = false;
  private decodedFrameCount = 0;
  private decodedFramesInCurrentDecoder = 0;
  private fedChunksWithoutOutput = 0;
  private firstChunkFedAt = 0;
  private chunksSinceLastOutput = 0;
  private unansweredChunkSince = 0;
  private lastOutputAt = 0;
  private lastFeedAtMs = 0;
  private lastFrameQueueWaitMs = 0;
  private queueHighSince = 0;
  private outputWatchdogTimer: ReturnType<typeof setTimeout> | null = null;
  private consecutiveSilentStalls = 0;
  private hadAltCodecHangInSession = false;
  private disposed = false;
  private pendingChunks: Array<{
    w: number;
    h: number;
    seq: number;
    isKey: boolean;
    isHevc: boolean;
    codecKind: ActiveVideoCodecKind;
    isDualYuv444: boolean;
    chunkBytes: Uint8Array;
    auxIsKey?: boolean;
    auxChunkBytes?: Uint8Array | null;
    enqueuedAt?: number;
  }> = [];
  private metaByTs = new Map<
    number,
    {
      w: number;
      h: number;
      seq: number;
      fedAt: number;
      queueAtFeed: number;
      interFeedGapMs: number;
      queueWaitMs?: number;
      isHevc: boolean;
      codecKind: ActiveVideoCodecKind;
      isDualYuv444: boolean;
    }
  >();
  private auxDecoder: VideoDecoder | null = null;
  private auxConfiguredW = 0;
  private auxConfiguredH = 0;
  private auxActiveAvcC: Uint8Array | null = null;
  private auxCachedAvcC: Uint8Array | null = null;
  private auxCachedCodec = "";
  private auxLastSps: Uint8Array | null = null;
  private auxLastStructuralSps: Uint8Array | null = null;
  private auxLastPps: Uint8Array | null = null;
  private auxWaitingForKey = true;
  private auxLastFedSeq = 0;
  private dualModeActive = false;
  private pendingHybridMasksBySeq = new Map<number, HybridVideoMaskMeta>();
  private lastHybridColorFlags: number | undefined = undefined;
  private lastAppliedColorFlags: number | undefined = undefined;
  private lastAppliedHevcColorFlags: number | undefined = undefined;
  private liveYuv444Active = false;
  private mainCopyRing: Uint8Array[] = [];
  private mainCopyRingIdx = 0;
  private auxCopyRing: Uint8Array[] = [];
  private auxCopyRingIdx = 0;
  private mainOutputByTs = new Map<
    number,
    {
      main: Yuv420PlanarFrame;
      w: number;
      h: number;
      seq: number;
      decodeMs: number;
      remainingBacklog: number;
      timer: ReturnType<typeof setTimeout> | null;
    }
  >();
  private auxOutputByTs = new Map<number, Yuv420PlanarFrame>();
  private onFrame: (
    frame: VideoFrame,
    w: number,
    h: number,
    seq: number,
    decodeMs: number,
    isHevc: boolean,
    remainingBacklog: number
  ) => void;
  public onYuv444Frame?: (
    planes: DualYuv444Planes,
    w: number,
    h: number,
    seq: number,
    decodeMs: number,
    remainingBacklog: number
  ) => void;
  public onYuv444StateChange?: (active: boolean) => void;
  public onActiveCodecChange?: (codec: ActiveVideoCodecKind) => void;
  public onCodecFallback?: (failedCodec: "hevc" | "av1" | "vp9") => void;
  private onNeedKeyframe: () => void;
  private onFatalFallback: () => void;
  private onHevcFallback?: () => void;

  constructor(
    codec: string,
    onFrame: (
      frame: VideoFrame,
      w: number,
      h: number,
      seq: number,
      decodeMs: number,
      isHevc: boolean,
      remainingBacklog: number
    ) => void,
    onNeedKeyframe: () => void,
    onFatalFallback: () => void,
    hardwareAcceleration: HardwareAcceleration = "prefer-hardware",
    hevcFallbackCodec: string | null = null,
    onHevcFallback?: () => void,
    extraOptions?: {
      av1Codec?: string | null;
      vp9Codec?: string | null;
      decoderMode?: VideoDecoderMode;
      onActiveCodecChange?: (codec: ActiveVideoCodecKind) => void;
      onCodecFallback?: (failedCodec: "hevc" | "av1" | "vp9") => void;
    }
  ) {
    this.fallbackCodec = codec;
    this.hevcFallbackCodec = hevcFallbackCodec;
    this.av1FallbackCodec = extraOptions?.av1Codec ?? null;
    this.vp9FallbackCodec = extraOptions?.vp9Codec ?? null;
    this.cachedCodec = codec;
    this.decoderMode = extraOptions?.decoderMode ?? "auto";
    this.cachedHevcCodec =
      hevcFallbackCodec || (this.decoderMode === "software" ? null : "hvc1.1.6.L120.B0");
    this.hardwareAcceleration = hardwareAcceleration;
    this.initialHardwareAcceleration = hardwareAcceleration;
    this.onFrame = onFrame;
    this.onNeedKeyframe = onNeedKeyframe;
    this.onFatalFallback = onFatalFallback;
    this.onHevcFallback = onHevcFallback;
    this.onActiveCodecChange = extraOptions?.onActiveCodecChange;
    this.onCodecFallback = extraOptions?.onCodecFallback;
  }

  public setAlternativeCodecs(
    av1Codec: string | null,
    vp9Codec: string | null,
    hevcCodec?: string | null
  ): void {
    this.av1FallbackCodec = av1Codec;
    this.vp9FallbackCodec = vp9Codec;
    if (hevcCodec !== undefined) {
      this.hevcFallbackCodec = hevcCodec;
      if (hevcCodec !== null) {
        this.cachedHevcCodec = hevcCodec;
      } else if (this.decoderMode === "software") {
        this.hevcFallbackCodec = null;
        this.cachedHevcCodec = null;
        this.cachedHvcC = null;
      }
    }
  }

  public setDecoderMode(
    mode: VideoDecoderMode,
    probedAccel: HardwareAcceleration = "prefer-hardware"
  ): void {
    const nextAccel = resolveDecoderHardwareAcceleration(mode, probedAccel);
    if (
      this.decoderMode === mode &&
      this.initialHardwareAcceleration === nextAccel &&
      this.hardwareAcceleration === nextAccel
    ) {
      return;
    }
    this.decoderMode = mode;
    this.initialHardwareAcceleration = nextAccel;
    this.hardwareAcceleration = nextAccel;
    if (mode === "software") {
      this.hevcFallbackCodec = null;
      this.cachedHevcCodec = null;
      this.cachedHvcC = null;
      this.av1FallbackCodec = null;
      this.vp9FallbackCodec = null;
    }
    this.errorCount = 0;
    this.consecutiveSilentStalls = 0;
    this.swFallbackPixels = 0;
    this.closeDecoder();
    this.closeAuxDecoder();
    this.waitingForKey = true;
    this.auxWaitingForKey = true;
    this.requestKeyframeThrottled();
  }

  public getDecodedFrameCount(): number {
    return this.decodedFrameCount;
  }

  public getLastFrameQueueWaitMs(): number {
    return this.lastFrameQueueWaitMs;
  }

  public isLiveYuv444(): boolean {
    return this.liveYuv444Active;
  }

  private setLiveYuv444(active: boolean): void {
    if (this.liveYuv444Active === active) return;
    this.liveYuv444Active = active;
    try {
      this.onYuv444StateChange?.(active);
    } catch {
      // ignore listener errors
    }
  }

  private nextRingSlot(ring: Uint8Array[], idx: number, minBytes: number): { buf: Uint8Array | undefined; nextIdx: number } {
    const slotCount = 4;
    const slot = ring[idx];
    const nextIdx = (idx + 1) % slotCount;
    if (slot && slot.byteLength >= minBytes) {
      return { buf: slot, nextIdx };
    }
    return { buf: undefined, nextIdx };
  }

  private storeRingSlot(ring: Uint8Array[], prevIdx: number, backing: Uint8Array): void {
    const slotIdx = (prevIdx + 3) % 4;
    ring[slotIdx] = backing;
  }

  private clearPendingDualPairings(flushBeforeTs?: number): void {
    for (const [ts, entry] of Array.from(this.mainOutputByTs.entries())) {
      if (flushBeforeTs !== undefined && ts >= flushBeforeTs) continue;
      if (entry.timer !== null) {
        clearTimeout(entry.timer);
      }
      this.mainOutputByTs.delete(ts);
      if (flushBeforeTs !== undefined && !this.disposed && this.onYuv444Frame) {
        this.onYuv444Frame(
          { width: entry.w, height: entry.h, main: entry.main, aux: null },
          entry.w,
          entry.h,
          entry.seq,
          entry.decodeMs,
          entry.remainingBacklog
        );
      }
    }
    for (const ts of Array.from(this.auxOutputByTs.keys())) {
      if (flushBeforeTs === undefined || ts < flushBeforeTs) {
        this.auxOutputByTs.delete(ts);
      }
    }
  }

  private clearOutputWatchdog(): void {
    if (this.outputWatchdogTimer !== null) {
      clearTimeout(this.outputWatchdogTimer);
      this.outputWatchdogTimer = null;
    }
  }

  private armOutputWatchdog(): void {
    if (
      this.disposed ||
      this.outputWatchdogTimer !== null ||
      this.chunksSinceLastOutput <= 0
    ) {
      return;
    }
    const delayMs =
      !this.hasDecodedAnyFrame || this.decodedFramesInCurrentDecoder === 0 ? 1500 : 1200;
    this.outputWatchdogTimer = setTimeout(() => {
      this.outputWatchdogTimer = null;
      if (this.disposed || this.chunksSinceLastOutput <= 0) return;
      this.handleSilentStall("output_watchdog");
    }, delayMs);
  }

  private handleSilentStall(reason: string): boolean {
    if (this.disposed) return false;
    const rawKind = this.configuredCodecKind;
    const altAlreadyDisabled =
      (rawKind === "hevc" && this.hevcDisabled) ||
      (rawKind === "av1" && this.av1Disabled) ||
      (rawKind === "vp9" && this.vp9Disabled);
    const codecKind = altAlreadyDisabled ? "h264" : rawKind;
    if (
      reason === "external_stall" &&
      codecKind === "h264" &&
      this.chunksSinceLastOutput === 0 &&
      (this.decoder?.decodeQueueSize ?? 0) === 0
    ) {
      logDiag(
        "info",
        "video.decoder",
        `external_stall ignored on freshly reopened h264 decoder (chunks=0 qSize=0); requesting keyframe`
      );
      this.requestKeyframeThrottled();
      return false;
    }
    this.clearOutputWatchdog();
    this.consecutiveSilentStalls += 1;
    const isAndroid =
      typeof navigator !== "undefined" && /\bAndroid\b/i.test(navigator.userAgent);
    const allowSoftwareFallback =
      !(isAndroid && this.configuredW * this.configuredH > 1200 * 2560);
    const action = decideSilentStallAction({
      activeCodec: codecKind,
      hwAccel: this.hardwareAcceleration,
      consecutiveStalls: this.consecutiveSilentStalls,
      hadAltCodecHangInSession: this.hadAltCodecHangInSession,
      allowSoftwareFallback,
      hasDecodedAnyFrame: this.hasDecodedAnyFrame,
    });
    logDiag(
      "warn",
      "video.decoder",
      `silent stall (${reason}) codec=${codecKind} hw=${this.hardwareAcceleration} streak=${this.consecutiveSilentStalls} chunks=${this.chunksSinceLastOutput} qSize=${this.decoder?.decodeQueueSize ?? 0} -> ${action}`
    );
    switch (action) {
      case "drop_alt_codec_to_h264":
        this.hadAltCodecHangInSession = true;
        this.consecutiveSilentStalls = 0;
        if (codecKind === "hevc" || codecKind === "av1" || codecKind === "vp9") {
          this.handleAltCodecError(codecKind, true, true);
        } else {
          this.closeDecoder();
          this.waitingForKey = true;
          this.requestKeyframeThrottled();
        }
        return false;
      case "switch_to_software_h264":
        this.hardwareAcceleration = "prefer-software";
        this.swFallbackPixels = Math.max(
          this.swFallbackPixels,
          Math.max(1, this.configuredW) * Math.max(1, this.configuredH)
        );
        this.consecutiveSilentStalls = 0;
        this.closeDecoder();
        this.waitingForKey = true;
        this.requestKeyframeThrottled();
        return false;
      case "reopen_same":
        if (
          this.hasDecodedAnyFrame &&
          codecKind === "h264" &&
          this.decoderMode !== "software" &&
          this.hardwareAcceleration === "prefer-software" &&
          this.consecutiveSilentStalls >= 3
        ) {
          this.useAnnexBFallback = !this.useAnnexBFallback;
          this.hardwareAcceleration = "prefer-hardware";
          this.consecutiveSilentStalls = 0;
        }
        this.closeDecoder();
        this.waitingForKey = true;
        this.requestKeyframeThrottled();
        return false;
      case "fatal_fallback":
        this.closeDecoder();
        this.onFatalFallback();
        return true;
    }
  }

  /**
   * Escalates recovery when the outer watchdog detects incoming video packets without
   * rendered frames (e.g. a silent WebCodecs stall).
   */
  public forceStepDownOnExternalStall(): boolean {
    if (this.disposed) return false;
    const rawKind = this.configuredCodecKind;
    const wasAltActive =
      (rawKind === "hevc" && !this.hevcDisabled) ||
      (rawKind === "av1" && !this.av1Disabled) ||
      (rawKind === "vp9" && !this.vp9Disabled);
    this.handleSilentStall("external_stall");
    const afterDisabled =
      (rawKind === "hevc" && this.hevcDisabled) ||
      (rawKind === "av1" && this.av1Disabled) ||
      (rawKind === "vp9" && this.vp9Disabled);
    return wasAltActive && afterDisabled;
  }

  /**
   * Resets frame-sequence tracking and enforces IDR keyframe re-anchoring whenever the controller
   * re-subscribes after background pause or mid-session stall recovery.
   */
  public resetForResubscribe(): void {
    this.keyframeReqBackoffMs = 250;
    if (this.chunksSinceLastOutput > 0 || (this.decoder?.decodeQueueSize ?? 0) > 0) {
      this.closeDecoder();
    }
    this.waitingForKey = true;
    this.auxWaitingForKey = true;
    this.lastFedSeq = 0;
    this.auxLastFedSeq = 0;
    this.chunksSinceLastOutput = 0;
    this.unansweredChunkSince = 0;
    this.lastFeedAtMs = 0;
    this.lastFrameQueueWaitMs = 0;
    this.queueHighSince = 0;
    this.metaByTs.clear();
    this.pendingHybridMasksBySeq.clear();
    this.lastHybridColorFlags = undefined;
    this.lastAppliedColorFlags = undefined;
    this.lastAppliedHevcColorFlags = undefined;
    this.cachedAvcC = null;
    this.cachedHvcC = null;
    this.lastStructuralSps = null;
    this.lastStructuralHevcVps = null;
    this.lastStructuralHevcSps = null;
    this.clearPendingDualPairings();
    this.lastReportedCodecKind = null;
    this.setLiveYuv444(false);
  }

  public reenableAltCodec(kind?: "hevc" | "av1" | "vp9"): void {
    if (!kind || kind === "hevc") {
      this.hevcDisabled = false;
      this.hevcErrorCount = 0;
    }
    if (!kind || kind === "av1") {
      this.av1Disabled = false;
      this.av1ErrorCount = 0;
    }
    if (!kind || kind === "vp9") {
      this.vp9Disabled = false;
      this.vp9ErrorCount = 0;
    }
  }

  private requestKeyframeThrottled() {
    const now = performance.now();
    if (this.lastKeyframeReqAt === 0 || now - this.lastKeyframeReqAt >= this.keyframeReqBackoffMs) {
      const since = this.lastKeyframeReqAt === 0 ? Infinity : now - this.lastKeyframeReqAt;
      this.keyframeReqBackoffMs = nextKeyframeRequestBackoffMs(this.keyframeReqBackoffMs, since);
      this.lastKeyframeReqAt = now;
      this.onNeedKeyframe();
    }
  }

  private handleH264DecoderError(w: number, h: number, closeFirst: boolean): boolean {
    this.errorCount++;
    if (closeFirst) {
      this.closeDecoder();
    }
    this.waitingForKey = true;
    if (this.errorCount >= 2 && this.hardwareAcceleration !== "prefer-software") {
      const prevAccel = this.hardwareAcceleration;
      this.hardwareAcceleration = "prefer-software";
      this.swFallbackPixels = Math.max(this.swFallbackPixels, Math.max(1, w) * Math.max(1, h));
      logDiag(
        "warn",
        "video.decoder",
        `H264 switching from ${prevAccel} to prefer-software after ${this.errorCount} errors (${w}x${h})`
      );
    }
    if (!this.hasDecodedAnyFrame) {
      if (!this.useAnnexBFallback && this.errorCount === 4) {
        this.useAnnexBFallback = true;
      } else if (this.errorCount >= 10) {
        this.onFatalFallback();
        return true;
      }
    } else if (this.errorCount > 6) {
      // Once H.264 has decoded frames on this device, NEVER downgrade mid-session
      // to software RGB565 on poor networks — hold the last crisp frame and wait for next IDR!
      this.errorCount = 6;
    }
    return false;
  }

  private handleAltCodecError(
    kind: "hevc" | "av1" | "vp9",
    closeFirst: boolean,
    forceDrop = false
  ): void {
    if (closeFirst) {
      this.closeDecoder();
    }
    this.waitingForKey = true;
    if (kind === "hevc") {
      this.hevcErrorCount = forceDrop ? Math.max(2, this.hevcErrorCount + 1) : this.hevcErrorCount + 1;
      if (this.hevcErrorCount >= 2 && !this.hevcDisabled) {
        this.hevcDisabled = true;
        this.onCodecFallback?.("hevc");
        this.onHevcFallback?.();
        return;
      }
    } else if (kind === "av1") {
      this.av1ErrorCount = forceDrop ? Math.max(2, this.av1ErrorCount + 1) : this.av1ErrorCount + 1;
      if (this.av1ErrorCount >= 2 && !this.av1Disabled) {
        this.av1Disabled = true;
        this.onCodecFallback?.("av1");
        return;
      }
    } else {
      this.vp9ErrorCount = forceDrop ? Math.max(2, this.vp9ErrorCount + 1) : this.vp9ErrorCount + 1;
      if (this.vp9ErrorCount >= 2 && !this.vp9Disabled) {
        this.vp9Disabled = true;
        this.onCodecFallback?.("vp9");
        return;
      }
    }
    this.requestKeyframeThrottled();
  }

  private ensureDecoder(
    w: number,
    h: number,
    codec: string,
    description: Uint8Array | null,
    isHevc: boolean,
    codecKind: ActiveVideoCodecKind = isHevc ? "hevc" : "h264"
  ): boolean {
    if (this.disposed) return false;
    if (
      codecKind === "h264" &&
      this.decoderMode !== "software" &&
      this.hardwareAcceleration === "prefer-software" &&
      this.initialHardwareAcceleration !== "prefer-software" &&
      this.swFallbackPixels > 1200 * 2560 &&
      w * h <= 1200 * 2560
    ) {
      this.hardwareAcceleration = this.initialHardwareAcceleration;
      this.errorCount = 0;
      this.swFallbackPixels = 0;
      logDiag(
        "info",
        "video.decoder",
        `H264 restoring ${this.initialHardwareAcceleration} mode after resolution drop (${w}x${h})`
      );
    }
    const sameDesc =
      description === null
        ? this.activeAvcC === null
        : arraysEqual(this.activeAvcC, description);
    if (
      this.decoder &&
      this.decoder.state === "configured" &&
      this.configuredW === w &&
      this.configuredH === h &&
      this.configuredHevc === isHevc &&
      this.configuredCodecKind === codecKind &&
      sameDesc
    ) {
      return true;
    }
    this.closeDecoder(true);
    try {
      const dec = new VideoDecoder({
        output: (vf: VideoFrame) => {
          if (this.disposed) {
            vf.close();
            return;
          }
          const meta = this.metaByTs.get(vf.timestamp);
          this.metaByTs.delete(vf.timestamp);
          if (this.metaByTs.size > 96) {
            this.metaByTs.clear();
          }
          const fw = meta?.w || vf.displayWidth || vf.codedWidth;
          const fh = meta?.h || vf.displayHeight || vf.codedHeight;
          const fseq = meta?.seq || Math.max(1, Math.round(vf.timestamp / 16667));
          const nowOut = performance.now();
          const prevOut = this.lastOutputAt;
          // Separate true marginal per-frame hardware service time (`nowOut - prevOut`) from
          // hardware pipeline latency whenever a chunk overlapped an in-flight frame (`prevOut > meta.fedAt`),
          // including Android AMediaCodec where `decodeQueueSize` drains to 0 on NDK input-slot enqueue.
          const effectiveStart = meta
            ? prevOut > meta.fedAt
              ? prevOut
              : meta.fedAt
            : nowOut - 2.0;
          let decodeMs = Math.max(
            0.2,
            Math.round((nowOut - effectiveStart) * 10) / 10
          );
          if (
            meta &&
            prevOut <= meta.fedAt &&
            (this.decodedFrameCount === 0 || meta.interFeedGapMs >= 150) &&
            decodeMs > 32
          ) {
            decodeMs = 32;
          }
          this.lastFrameQueueWaitMs =
            meta?.queueWaitMs && meta.queueWaitMs > 0
              ? Math.round(meta.queueWaitMs * 10) / 10
              : 0;
          const pktIsHevc = meta?.isHevc ?? isHevc;
          const pktCodecKind: ActiveVideoCodecKind = meta?.codecKind ?? codecKind;
          const pktIsDual = meta?.isDualYuv444 ?? false;
          this.hasDecodedAnyFrame = true;
          this.decodedFrameCount += 1;
          this.decodedFramesInCurrentDecoder += 1;
          this.lastOutputAt = nowOut;
          this.clearOutputWatchdog();
          this.consecutiveSilentStalls = 0;
          this.chunksSinceLastOutput = 0;
          this.unansweredChunkSince = 0;
          this.queueHighSince = 0;
          this.errorCount = 0;
          if (pktCodecKind === "hevc") {
            this.hevcErrorCount = 0;
          } else if (pktCodecKind === "av1") {
            this.av1ErrorCount = 0;
          } else if (pktCodecKind === "vp9") {
            this.vp9ErrorCount = 0;
          }
          if (this.lastReportedCodecKind !== pktCodecKind) {
            this.lastReportedCodecKind = pktCodecKind;
            try {
              this.onActiveCodecChange?.(pktCodecKind);
            } catch {
              // ignore listener errors
            }
          }
          const remainingBacklog =
            (dec.state === "configured" ? dec.decodeQueueSize : 0) +
            this.pendingChunks.length;
          if (pktIsDual && this.onYuv444Frame && canCopyYuvPlanarFromVideoFrame(vf)) {
            const vfTs = vf.timestamp;
            const allocSz = vf.allocationSize();
            const slot = this.nextRingSlot(this.mainCopyRing, this.mainCopyRingIdx, allocSz);
            this.mainCopyRingIdx = slot.nextIdx;
            void extractYuv420PlanarAndClose(vf, slot.buf).then((extracted) => {
              if (this.disposed || !extracted || !this.onYuv444Frame) return;
              this.storeRingSlot(this.mainCopyRing, this.mainCopyRingIdx, extracted.backing);
              const matchedAux = this.auxOutputByTs.get(vfTs);
              if (matchedAux) {
                this.auxOutputByTs.delete(vfTs);
                this.clearPendingDualPairings(vfTs);
                this.setLiveYuv444(true);
                this.onYuv444Frame(
                  { width: fw, height: fh, main: extracted.planar, aux: matchedAux },
                  fw,
                  fh,
                  fseq,
                  decodeMs,
                  remainingBacklog
                );
                return;
              }
              const timer = setTimeout(() => {
                const pending = this.mainOutputByTs.get(vfTs);
                if (!pending) return;
                this.mainOutputByTs.delete(vfTs);
                if (this.disposed || !this.onYuv444Frame) return;
                this.setLiveYuv444(false);
                this.onYuv444Frame(
                  { width: pending.w, height: pending.h, main: pending.main, aux: null },
                  pending.w,
                  pending.h,
                  pending.seq,
                  pending.decodeMs,
                  pending.remainingBacklog
                );
              }, 14);
              this.mainOutputByTs.set(vfTs, {
                main: extracted.planar,
                w: fw,
                h: fh,
                seq: fseq,
                decodeMs,
                remainingBacklog,
                timer,
              });
              if (this.mainOutputByTs.size > 12) {
                this.clearPendingDualPairings(vfTs - 16667 * 4);
              }
            });
          } else {
            if (!pktIsDual) {
              this.setLiveYuv444(false);
            }
            this.onFrame(vf, fw, fh, fseq, decodeMs, pktIsHevc, remainingBacklog);
          }
          this.drainPendingChunks();
        },
        error: (err) => {
          if (this.disposed) return;
          const errMsg = err instanceof Error ? err.message : String(err);
          const cfgW = this.configuredW || w;
          const cfgH = this.configuredH || h;
          logDiag(
            "warn",
            "video.decoder",
            `${codecKind.toUpperCase()} VideoDecoder error (${cfgW}x${cfgH}): ${errMsg}`
          );
          if (codecKind === "hevc" || codecKind === "av1" || codecKind === "vp9") {
            this.handleAltCodecError(codecKind, true);
            return;
          }
          if (this.handleH264DecoderError(cfgW, cfgH, true)) {
            return;
          }
          this.requestKeyframeThrottled();
        },
      });
      const codecAttempts =
        codecKind === "av1"
          ? (() => {
              const sized = pickAv1CodecForSize(w, h, null);
              const minLvl = minAv1LevelForSize(w, h);
              const ordered = [
                codec,
                sized,
                "av01.0.13M.08",
                "av01.0.12M.08",
                "av01.0.17M.08",
                this.av1FallbackCodec,
                "av01.0.09M.08",
                "av01.0.08M.08",
                "av01.0.04M.08",
              ].filter((c): c is string => Boolean(c));
              const highEnough = ordered.filter((c) => (parseAv1CodecLevel(c) ?? 0) >= minLvl);
              const lower = ordered.filter((c) => (parseAv1CodecLevel(c) ?? 0) < minLvl);
              return Array.from(new Set([...highEnough, ...lower]));
            })()
          : codecKind === "vp9"
          ? Array.from(
              new Set(
                [
                  codec,
                  pickVp9CodecForSize(w, h, null),
                  "vp09.00.51.08",
                  "vp09.00.50.08",
                  "vp09.00.41.08",
                  this.vp9FallbackCodec,
                  "vp09.00.31.08",
                  "vp09.00.10.08",
                ].filter((c): c is string => Boolean(c))
              )
            )
          : isHevc
          ? Array.from(
              new Set([
                codec,
                codec.replace(/^hvc1\./, "hev1."),
                this.hevcFallbackCodec || "hvc1.1.6.L120.B0",
                "hev1.1.6.L120.B0",
                "hvc1.1.6.L93.B0",
              ])
            )
          : Array.from(
              new Set([
                codec,
                codec.startsWith("avc1.64") ? "avc1.640033" : "avc1.4d4033",
                codec.startsWith("avc1.64") ? "avc1.64002a" : "avc1.4d402a",
                this.fallbackCodec,
                "avc1.64002a",
                "avc1.42e02a",
                "avc1.42e028",
              ])
            );
      const accelAttempts: HardwareAcceleration[] =
        this.hardwareAcceleration === "prefer-hardware"
          ? ["prefer-hardware", "no-preference"]
          : this.hardwareAcceleration === "prefer-software"
          ? ["prefer-software", "no-preference"]
          : [this.hardwareAcceleration];
      let configured = false;
      let chosenCodec = codec;
      let chosenAccel: HardwareAcceleration = this.hardwareAcceleration;
      for (const accel of accelAttempts) {
        for (const candidateCodec of codecAttempts) {
          try {
            const cfg: VideoDecoderConfig = {
              codec: candidateCodec,
              codedWidth: w,
              codedHeight: h,
              hardwareAcceleration: accel,
              optimizeForLatency: true,
            };
            if (description) {
              cfg.description = description;
            }
            if (codecKind === "vp9" || codecKind === "av1") {
              // Supply explicit BT.709 colorimetry defaults for VP9/AV1 so WebCodecs does not
              // guess BT.601 when bitstream color metadata is omitted; decoders still honor
              // explicit bitstream color_config / color_space headers when present.
              if (this.lastHybridColorFlags !== undefined) {
                const matrixCode = (this.lastHybridColorFlags >> 1) & 3;
                const fullRange = (this.lastHybridColorFlags & 1) !== 0;
                const isBt601 = matrixCode === 1;
                cfg.colorSpace = {
                  primaries: isBt601 ? "smpte170m" : "bt709",
                  transfer: "bt709",
                  matrix: isBt601 ? "smpte170m" : "bt709",
                  fullRange,
                };
              } else {
                cfg.colorSpace = {
                  primaries: "bt709",
                  transfer: "bt709",
                  matrix: "bt709",
                  fullRange: false,
                };
              }
            }
            dec.configure(cfg);
            chosenCodec = candidateCodec;
            chosenAccel = accel;
            configured = true;
            break;
          } catch {
            // Try next codec string / acceleration variant
          }
        }
        if (configured) break;
      }
      if (!configured) {
        try {
          dec.close();
        } catch {
          // ignore
        }
        throw new Error("VideoDecoder configure rejected all codec candidates");
      }
      logDiag(
        "info",
        "video.decoder",
        `configured ${codecKind.toUpperCase()} codec=${chosenCodec} ${w}x${h} hw=${chosenAccel}`
      );
      this.decoder = dec;
      this.configuredW = w;
      this.configuredH = h;
      this.configuredHevc = isHevc;
      this.configuredCodecKind = codecKind;
      this.activeAvcC = description ? new Uint8Array(description) : null;
      // A freshly configured WebCodecs `VideoDecoder` strictly requires its first chunk to be `"key"`.
      this.waitingForKey = true;
      return true;
    } catch {
      if (codecKind === "hevc" || codecKind === "av1" || codecKind === "vp9") {
        this.handleAltCodecError(codecKind, false);
        return false;
      }
      if (this.handleH264DecoderError(w, h, false)) {
        return false;
      }
      this.requestKeyframeThrottled();
      return false;
    }
  }

  private ensureAuxDecoder(
    w: number,
    h: number,
    codec: string,
    description: Uint8Array | null
  ): boolean {
    if (this.disposed) return false;
    const sameDesc =
      description === null
        ? this.auxActiveAvcC === null
        : arraysEqual(this.auxActiveAvcC, description);
    if (
      this.auxDecoder &&
      this.auxDecoder.state === "configured" &&
      this.auxConfiguredW === w &&
      this.auxConfiguredH === h &&
      sameDesc
    ) {
      return true;
    }
    this.closeAuxDecoder();
    try {
      const dec = new VideoDecoder({
        output: (auxVf: VideoFrame) => {
          if (this.disposed || !this.onYuv444Frame || !canCopyYuvPlanarFromVideoFrame(auxVf)) {
            try {
              auxVf.close();
            } catch {
              // ignore
            }
            return;
          }
          const vfTs = auxVf.timestamp;
          const allocSz = auxVf.allocationSize();
          const slot = this.nextRingSlot(this.auxCopyRing, this.auxCopyRingIdx, allocSz);
          this.auxCopyRingIdx = slot.nextIdx;
          void extractYuv420PlanarAndClose(auxVf, slot.buf).then((extracted) => {
            if (this.disposed || !extracted || !this.onYuv444Frame) return;
            this.storeRingSlot(this.auxCopyRing, this.auxCopyRingIdx, extracted.backing);
            const matchedMain = this.mainOutputByTs.get(vfTs);
            if (matchedMain) {
              if (matchedMain.timer !== null) {
                clearTimeout(matchedMain.timer);
              }
              this.mainOutputByTs.delete(vfTs);
              this.clearPendingDualPairings(vfTs);
              this.setLiveYuv444(true);
              this.onYuv444Frame(
                {
                  width: matchedMain.w,
                  height: matchedMain.h,
                  main: matchedMain.main,
                  aux: extracted.planar,
                },
                matchedMain.w,
                matchedMain.h,
                matchedMain.seq,
                matchedMain.decodeMs,
                matchedMain.remainingBacklog
              );
              return;
            }
            this.auxOutputByTs.set(vfTs, extracted.planar);
            if (this.auxOutputByTs.size > 12) {
              const oldest = this.auxOutputByTs.keys().next().value;
              if (oldest !== undefined) {
                this.auxOutputByTs.delete(oldest);
              }
            }
          });
        },
        error: (err) => {
          if (this.disposed) return;
          const errMsg = err instanceof Error ? err.message : String(err);
          logDiag(
            "warn",
            "video.decoder",
            `YUV444 Aux VideoDecoder error (${w}x${h}): ${errMsg}`
          );
          this.closeAuxDecoder();
          this.setLiveYuv444(false);
          this.requestKeyframeThrottled();
        },
      });
      const codecAttempts = Array.from(
        new Set([
          codec,
          codec.startsWith("avc1.64") ? "avc1.640033" : "avc1.4d4033",
          codec.startsWith("avc1.64") ? "avc1.64002a" : "avc1.4d402a",
          this.fallbackCodec,
          "avc1.64002a",
          "avc1.42e02a",
          "avc1.42e028",
        ])
      );
      const accelAttempts: HardwareAcceleration[] =
        this.hardwareAcceleration === "prefer-hardware"
          ? ["prefer-hardware", "no-preference"]
          : this.hardwareAcceleration === "prefer-software"
          ? ["prefer-software", "no-preference"]
          : [this.hardwareAcceleration];
      let configured = false;
      for (const accel of accelAttempts) {
        for (const candidateCodec of codecAttempts) {
          try {
            const cfg: VideoDecoderConfig = {
              codec: candidateCodec,
              codedWidth: w,
              codedHeight: h,
              hardwareAcceleration: accel,
              optimizeForLatency: true,
            };
            if (description) {
              cfg.description = description;
            }
            dec.configure(cfg);
            configured = true;
            break;
          } catch {
            // Try next candidate
          }
        }
        if (configured) break;
      }
      if (!configured) {
        try {
          dec.close();
        } catch {
          // ignore
        }
        return false;
      }
      this.auxDecoder = dec;
      this.auxConfiguredW = w;
      this.auxConfiguredH = h;
      this.auxActiveAvcC = description ? new Uint8Array(description) : null;
      this.auxWaitingForKey = true;
      return true;
    } catch {
      return false;
    }
  }

  private closeAuxDecoder(): void {
    if (this.auxDecoder) {
      try {
        if (this.auxDecoder.state !== "closed") {
          this.auxDecoder.close();
        }
      } catch {
        // ignore
      }
      this.auxDecoder = null;
    }
    this.auxConfiguredW = 0;
    this.auxConfiguredH = 0;
    this.auxActiveAvcC = null;
    this.auxWaitingForKey = true;
    this.auxLastFedSeq = 0;
    this.clearPendingDualPairings();
  }

  private prepareAuxChunk(
    w: number,
    h: number,
    seq: number,
    headerKey: boolean,
    auxAnnexB: Uint8Array
  ): { isKey: boolean; chunkBytes: Uint8Array } | null {
    if (this.useAnnexBFallback) {
      return null;
    }
    const parsed = parseAnnexBToAvc(auxAnnexB);
    let paramsChanged = false;
    if (parsed.sps && parsed.sps.byteLength >= 4 && !arraysEqual(this.auxLastSps, parsed.sps)) {
      const minLevelIdc = resolveAvcCodecLevelIdc(parsed.sps[3] ?? 0x28, w, h);
      const nextStructuralSps = rewriteH264SpsForZeroLatency(
        parsed.sps,
        true,
        undefined,
        minLevelIdc
      );
      const structuralChanged = !arraysEqual(this.auxLastStructuralSps, nextStructuralSps);
      this.auxLastSps = new Uint8Array(parsed.sps);
      if (structuralChanged) {
        this.auxLastStructuralSps = nextStructuralSps;
        paramsChanged = true;
      }
    }
    if (parsed.pps && parsed.pps.byteLength >= 1 && !arraysEqual(this.auxLastPps, parsed.pps)) {
      this.auxLastPps = new Uint8Array(parsed.pps);
      paramsChanged = true;
    }
    const isKey = headerKey || parsed.hasIdr;
    if (!parsed.avccPayload || !this.auxLastSps || !this.auxLastPps) {
      if (!this.auxLastSps || !this.auxLastPps) {
        this.auxWaitingForKey = true;
        this.requestKeyframeThrottled();
      }
      return null;
    }
    if (paramsChanged || !this.auxCachedAvcC) {
      const built = buildAvcCDecoderConfig(this.auxLastSps, this.auxLastPps, undefined, w, h);
      this.auxCachedAvcC = built.avcC;
      this.auxCachedCodec = built.codec;
    }
    if (!this.auxDecoder || this.auxDecoder.state !== "configured") {
      this.auxWaitingForKey = true;
    }
    if (this.auxWaitingForKey) {
      if (!isKey) {
        this.requestKeyframeThrottled();
        return null;
      }
      this.auxWaitingForKey = false;
    } else if (!isKey && this.auxLastFedSeq > 0) {
      const expectedSeq = (this.auxLastFedSeq + 1) >>> 0;
      if (seq !== expectedSeq) {
        this.auxWaitingForKey = true;
        this.requestKeyframeThrottled();
        return null;
      }
    }
    if (!this.ensureAuxDecoder(w, h, this.auxCachedCodec, this.auxCachedAvcC) || !this.auxDecoder) {
      return null;
    }
    if (this.auxWaitingForKey) {
      if (!isKey) {
        this.requestKeyframeThrottled();
        return null;
      }
      this.auxWaitingForKey = false;
    }
    if (this.auxDecoder.decodeQueueSize > 14 && !isKey) {
      this.auxWaitingForKey = true;
      this.requestKeyframeThrottled();
      return null;
    }
    return { isKey, chunkBytes: new Uint8Array(parsed.avccPayload) };
  }

  private submitAuxChunkAtTs(
    seq: number,
    isKey: boolean,
    chunkBytes: Uint8Array,
    ts: number
  ): void {
    if (!this.auxDecoder || this.auxDecoder.state !== "configured") {
      this.auxWaitingForKey = true;
      return;
    }
    try {
      this.auxLastFedSeq = seq;
      const chunk = new EncodedVideoChunk({
        type: isKey ? "key" : "delta",
        timestamp: ts,
        data: chunkBytes,
      });
      this.auxDecoder.decode(chunk);
    } catch {
      this.closeAuxDecoder();
      this.setLiveYuv444(false);
      this.requestKeyframeThrottled();
    }
  }

  public decodePacket(buf: ArrayBuffer): boolean {
    if (this.disposed || buf.byteLength <= 20) return false;
    const dv = new DataView(buf);
    if (dv.getUint32(0, true) !== LIVE_H264_PACKET_MAGIC) return false;

    const w = dv.getUint32(4, true);
    const h = dv.getUint32(8, true);
    const seq = dv.getUint32(12, true);
    const flags = dv.getUint32(16, true);
    const headerKey = (flags & 1) !== 0;
    const pktIsHevc = (flags & 2) !== 0;
    const pktIsYuv444Dual = (flags & 4) !== 0;
    const pktIsAv1 = (flags & 8) !== 0;
    const pktIsVp9 = (flags & 16) !== 0;
    const pktHasHybridMask = (flags & LIVE_H264_FLAG_HYBRID_MASK) !== 0;
    const codecKind: ActiveVideoCodecKind = pktIsAv1
      ? "av1"
      : pktIsVp9
      ? "vp9"
      : pktIsHevc
      ? "hevc"
      : "h264";
    if (w <= 0 || h <= 0) return false;
    if (pktIsAv1 && this.av1Disabled) {
      this.onCodecFallback?.("av1");
      return true;
    }
    if (pktIsVp9 && this.vp9Disabled) {
      this.onCodecFallback?.("vp9");
      return true;
    }
    if (pktIsHevc && this.hevcDisabled) {
      this.onCodecFallback?.("hevc");
      this.onHevcFallback?.();
      return true;
    }
    if (seq === this.lastFedSeq && !headerKey) return true;

    let rawBody = new Uint8Array(buf, 20);
    let pktBypassBridge = false;
    if (pktHasHybridMask) {
      if (rawBody.byteLength < 4) return false;
      const maskLen = rawBody[0] | (rawBody[1] << 8);
      const colorFlags = rawBody[2];
      const gridCols = rawBody[3];
      if (rawBody.byteLength < 4 + maskLen) return false;
      pktBypassBridge = (colorFlags & 0x08) !== 0;
      const maskColorFlags = colorFlags & 0x07;
      const maskBytes = rawBody.subarray(4, 4 + maskLen);
      if (this.pendingHybridMasksBySeq.size >= 64) {
        const oldest = this.pendingHybridMasksBySeq.keys().next().value;
        if (oldest !== undefined) this.pendingHybridMasksBySeq.delete(oldest);
      }
      this.pendingHybridMasksBySeq.set(seq >>> 0, {
        colorFlags: maskColorFlags,
        gridCols,
        dirtyTileBitmap: new Uint8Array(maskBytes),
        isKeyframe: headerKey,
      });
      this.lastHybridColorFlags = maskColorFlags;
      rawBody = rawBody.subarray(4 + maskLen);
    } else if (this.lastHybridColorFlags !== undefined) {
      this.lastHybridColorFlags = undefined;
    }
    let rawAnnexB: Uint8Array = rawBody;
    let auxAnnexB: Uint8Array | null = null;
    if (pktIsYuv444Dual) {
      if (pktIsHevc || pktIsAv1 || pktIsVp9) return false;
      const parts = parseDualYuv444Packet(rawBody);
      if (!parts) {
        this.requestKeyframeThrottled();
        return true;
      }
      rawAnnexB = parts.mainAnnexB;
      auxAnnexB = parts.auxAnnexB;
      this.dualModeActive = true;
    } else if (this.dualModeActive || this.auxDecoder || this.liveYuv444Active) {
      this.dualModeActive = false;
      this.closeAuxDecoder();
      this.setLiveYuv444(false);
    }
    let chunkBytes: Uint8Array = rawAnnexB;
    let isKey = headerKey;
    let targetCodec = pktIsAv1
      ? pickAv1CodecForSize(w, h, this.av1FallbackCodec)
      : pktIsVp9
      ? pickVp9CodecForSize(w, h, this.vp9FallbackCodec)
      : pktIsHevc
      ? this.hevcFallbackCodec || "hvc1.1.6.L120.B0"
      : this.fallbackCodec;
    let targetDesc: Uint8Array | null = null;

    if (pktIsAv1 || pktIsVp9) {
      // Raw AV1 OBU / VP9 frame payloads feed directly into WebCodecs without avcC/hvcC wrapping.
      chunkBytes = rawAnnexB;
      targetDesc = null;
      if (pktIsAv1 && isKey) {
        const parsedAv1 = parseAv1SequenceHeaderCodec(rawAnnexB);
        if (parsedAv1) {
          targetCodec = pickAv1CodecForSize(w, h, parsedAv1);
        }
      }
    } else if (pktIsHevc) {
      const parsed = parseAnnexBToHevc(rawAnnexB);
      const frameIsHevcKey = headerKey || parsed.hasIdr;
      let paramsChanged = false;
      const hevcConfigured =
        this.decoder !== null &&
        this.decoder.state === "configured" &&
        this.configuredHevc &&
        this.cachedHvcC !== null;
      const hevcColorFlagsChanged = this.lastHybridColorFlags !== this.lastAppliedHevcColorFlags;
      if (parsed.vps && parsed.vps.byteLength >= 4 && !arraysEqual(this.lastHevcVps, parsed.vps)) {
        const nextStructuralVps = normalizeHevcStructuralParamSet(32, parsed.vps);
        const vpsStructuralChanged = !arraysEqual(this.lastStructuralHevcVps, nextStructuralVps);
        this.lastHevcVps = new Uint8Array(parsed.vps);
        if (vpsStructuralChanged || !hevcConfigured) {
          this.lastStructuralHevcVps = nextStructuralVps;
          paramsChanged = true;
        }
      }
      if (parsed.sps && parsed.sps.byteLength >= 4 && !arraysEqual(this.lastHevcSps, parsed.sps)) {
        const colorAdjustedSps = rewriteHevcSpsForHybridColor(
          parsed.sps,
          this.lastHybridColorFlags
        );
        const nextStructuralSps = normalizeHevcStructuralParamSet(33, colorAdjustedSps);
        const spsStructuralChanged = !arraysEqual(this.lastStructuralHevcSps, nextStructuralSps);
        this.lastHevcSps = new Uint8Array(parsed.sps);
        this.lastAppliedHevcColorFlags = this.lastHybridColorFlags;
        if (spsStructuralChanged || !hevcConfigured) {
          this.lastStructuralHevcSps = nextStructuralSps;
          paramsChanged = true;
        }
      } else if (
        hevcColorFlagsChanged &&
        frameIsHevcKey &&
        this.lastHevcSps &&
        this.lastHevcSps.byteLength >= 4
      ) {
        this.lastAppliedHevcColorFlags = this.lastHybridColorFlags;
        this.lastStructuralHevcSps = normalizeHevcStructuralParamSet(
          33,
          rewriteHevcSpsForHybridColor(this.lastHevcSps, this.lastHybridColorFlags)
        );
        paramsChanged = true;
      }
      if (parsed.pps && parsed.pps.byteLength >= 2 && !arraysEqual(this.lastHevcPps, parsed.pps)) {
        if (!hevcConfigured || frameIsHevcKey || paramsChanged) {
          this.lastHevcPps = new Uint8Array(parsed.pps);
          paramsChanged = true;
        }
      }
      if (parsed.hasIdr) {
        isKey = true;
      }
      if (!parsed.hvccPayload || !this.lastHevcVps || !this.lastHevcSps || !this.lastHevcPps) {
        if (!this.lastHevcVps || !this.lastHevcSps || !this.lastHevcPps) {
          this.waitingForKey = true;
          this.requestKeyframeThrottled();
        }
        return true;
      }
      if (paramsChanged || !this.cachedHvcC) {
        const built = buildHvcCDecoderConfig(
          this.lastHevcVps,
          this.lastHevcSps,
          this.lastHevcPps,
          this.lastAppliedHevcColorFlags,
          w,
          h
        );
        this.cachedHvcC = built.hvcC;
        this.cachedHevcCodec = built.codec;
      }
      targetCodec = this.cachedHevcCodec || this.hevcFallbackCodec || "hvc1.1.6.L120.B0";
      targetDesc = this.cachedHvcC;
      chunkBytes = parsed.hvccPayload;
    } else if (!this.useAnnexBFallback) {
      const parsed = parseAnnexBToAvc(rawAnnexB);
      const frameIsKey = headerKey || parsed.hasIdr;
      let paramsChanged = false;
      const colorFlagsChanged = this.lastHybridColorFlags !== this.lastAppliedColorFlags;
      const dimsChanged =
        this.configuredW > 0 &&
        this.configuredH > 0 &&
        (this.configuredW !== w || this.configuredH !== h);
      if (parsed.sps && parsed.sps.byteLength >= 4 && !arraysEqual(this.lastSps, parsed.sps)) {
        const minLevelIdc = resolveAvcCodecLevelIdc(parsed.sps[3] ?? 0x28, w, h);
        const nextStructuralSps = rewriteH264SpsForZeroLatency(
          parsed.sps,
          true,
          this.lastHybridColorFlags,
          minLevelIdc
        );
        const structuralChanged = !arraysEqual(this.lastStructuralSps, nextStructuralSps);
        this.lastSps = new Uint8Array(parsed.sps);
        this.lastAppliedColorFlags = this.lastHybridColorFlags;
        if (structuralChanged) {
          this.lastStructuralSps = nextStructuralSps;
          paramsChanged = true;
        }
      } else if (
        (colorFlagsChanged || dimsChanged) &&
        frameIsKey &&
        this.lastSps &&
        this.lastSps.byteLength >= 4
      ) {
        const minLevelIdc = resolveAvcCodecLevelIdc(this.lastSps[3] ?? 0x28, w, h);
        this.lastAppliedColorFlags = this.lastHybridColorFlags;
        this.lastStructuralSps = rewriteH264SpsForZeroLatency(
          this.lastSps,
          true,
          this.lastHybridColorFlags,
          minLevelIdc
        );
        paramsChanged = true;
      }
      if (parsed.pps && parsed.pps.byteLength >= 1 && !arraysEqual(this.lastPps, parsed.pps)) {
        this.lastPps = new Uint8Array(parsed.pps);
        paramsChanged = true;
      }
      if (parsed.hasIdr) {
        isKey = true;
      }
      if (!parsed.avccPayload || !this.lastSps || !this.lastPps) {
        if (!this.lastSps || !this.lastPps) {
          this.waitingForKey = true;
          this.requestKeyframeThrottled();
        }
        return true;
      }
      if (paramsChanged || !this.cachedAvcC) {
        const built = buildAvcCDecoderConfig(
          this.lastSps,
          this.lastPps,
          this.lastAppliedColorFlags,
          w,
          h
        );
        this.cachedAvcC = built.avcC;
        this.cachedCodec = built.codec;
      }
      targetCodec = this.cachedCodec;
      targetDesc = this.cachedAvcC;
      chunkBytes = parsed.avccPayload;
    } else {
      const rewrittenAnnexB = rewriteAnnexBH264StreamSps(
        rawAnnexB,
        this.lastHybridColorFlags,
        w,
        h
      );
      chunkBytes = rewrittenAnnexB.annexB;
      if (rewrittenAnnexB.hasIdr) {
        isKey = true;
      }
      if (rewrittenAnnexB.codec) {
        this.cachedCodec = rewrittenAnnexB.codec;
      }
      if (this.cachedCodec) {
        targetCodec = this.cachedCodec;
      }
    }

    if (!this.decoder || this.decoder.state !== "configured") {
      this.waitingForKey = true;
    }

    if (this.waitingForKey) {
      if (!isKey) {
        this.requestKeyframeThrottled();
        return true;
      }
      this.waitingForKey = false;
      this.keyframeReqBackoffMs = 250;
    } else if (!isKey && this.lastFedSeq > 0) {
      const expectedSeq = (this.lastFedSeq + 1) >>> 0;
      const seqDelta = (seq - expectedSeq) >>> 0;
      const validBypassBridge =
        pktHasHybridMask && pktBypassBridge && seqDelta > 0 && seqDelta <= 512;
      if (seq !== expectedSeq && !validBypassBridge) {
        // Strict P-frame reference continuity: NEVER feed out-of-order or skipped P-frames!
        // Immediately request a fresh IDR keyframe so macroblock mosaic can never appear.
        this.waitingForKey = true;
        this.requestKeyframeThrottled();
        return true;
      }
    }

    if (!this.ensureDecoder(w, h, targetCodec, targetDesc, pktIsHevc, codecKind) || !this.decoder) return true;
    if (this.waitingForKey) {
      if (!isKey) {
        this.requestKeyframeThrottled();
        return true;
      }
      this.waitingForKey = false;
    }

    const nowFeed = performance.now();
    const effectiveMaxInFlight = getEffectiveMaxInFlightDecodes(
      getMaxInFlightHwDecodes(),
      this.hardwareAcceleration,
      this.decodedFramesInCurrentDecoder
    );
    const decoderPrimed = this.decodedFramesInCurrentDecoder > 0;
    const qSize = this.decoder.decodeQueueSize;
    if (qSize <= 3) {
      this.queueHighSince = 0;
    } else if (qSize > 6 && this.queueHighSince === 0) {
      this.queueHighSince = nowFeed;
    }
    const unansweredElapsedMs =
      this.unansweredChunkSince > 0 ? Math.max(0, nowFeed - this.unansweredChunkSince) : 0;
    const genuinelyWedged =
      qSize > 36 ||
      isDecoderQueueWedged(
        qSize,
        effectiveMaxInFlight,
        unansweredElapsedMs,
        decoderPrimed
      );

    if (genuinelyWedged) {
      // Self-heal genuinely wedged hardware surface pools without false-tripping on 4-lane relay bursts!
      return !this.handleSilentStall("decoder_queue_wedged");
    }

    if (!decoderPrimed) {
      if (this.firstChunkFedAt === 0) {
        this.firstChunkFedAt = nowFeed;
      }
      this.fedChunksWithoutOutput += 1;
      if (this.fedChunksWithoutOutput >= 24 && nowFeed - this.firstChunkFedAt >= 1500) {
        return !this.handleSilentStall("zero_output_chunk_watchdog");
      }
    } else if (
      this.unansweredChunkSince > 0 &&
      (qSize === 0
        ? this.chunksSinceLastOutput >= 6 &&
          nowFeed - this.unansweredChunkSince >= 1500
        : (this.chunksSinceLastOutput >= 2 || this.pendingChunks.length >= 6) &&
          nowFeed - this.unansweredChunkSince >= 650)
    ) {
      return !this.handleSilentStall("post_idle_zero_output");
    }

    if (qSize > 14 && !isKey) {
      logDiag("warn", "video.decoder", `decodeQueueSize=${qSize} > 14, skipping P-frame and requesting IDR`);
      this.waitingForKey = true;
      this.requestKeyframeThrottled();
      return true;
    }

    let preparedAux: { isKey: boolean; chunkBytes: Uint8Array } | null = null;
    if (pktIsYuv444Dual && auxAnnexB && this.onYuv444Frame) {
      // Clone main AVCC slice before `parseAnnexBToAvc(auxAnnexB)` reuses `sharedAvccScratch`!
      chunkBytes = new Uint8Array(chunkBytes);
      preparedAux = this.prepareAuxChunk(w, h, seq, headerKey, auxAnnexB);
    }

    if (isKey && this.pendingChunks.length > 0) {
      // Keyframe fast-forward: drop any undecoded stale P-frames queued in JS before touching GPU!
      this.pendingChunks.length = 0;
      this.lastFrameQueueWaitMs = 0;
    }

    this.lastFedSeq = seq;
    // Cap in-flight hardware `VideoDecoder` depth (2 on Desktop for lowest latency; 4 on Android
    // so MediaCodec 2-frame DPB pools can run without starving) while sizing the JS pending ring
    // above Rust's `MAX_DOWNSTREAM_BURST_FRAMES = 8` so coalesced TCP/Wi-Fi bursts never drop P-frames.
    const MAX_PENDING_JS_CHUNKS = resolveMaxPendingJsChunks(effectiveMaxInFlight);
    if (
      !isKey &&
      (this.pendingChunks.length > 0 || qSize >= effectiveMaxInFlight)
    ) {
      if (this.pendingChunks.length >= MAX_PENDING_JS_CHUNKS) {
        const wedgedDrought =
          qSize > 0 &&
          isDecoderQueueWedged(
            qSize,
            effectiveMaxInFlight,
            this.unansweredChunkSince > 0
              ? Math.max(0, nowFeed - this.unansweredChunkSince)
              : 0,
            decoderPrimed
          );
        logDiag(
          "warn",
          "video.decoder",
          `burst backlog=${this.pendingChunks.length} >= ${MAX_PENDING_JS_CHUNKS}${
            wedgedDrought ? ` (wedged ${Math.round(nowFeed - (this.unansweredChunkSince || this.lastOutputAt))}ms)` : ""
          }, ${wedgedDrought ? "escalating silent stall recovery and " : ""}fast-forwarding to fresh IDR`
        );
        if (wedgedDrought) {
          return !this.handleSilentStall("burst_backlog_wedged");
        }
        this.pendingChunks.length = 0;
        this.lastFrameQueueWaitMs = 0;
        this.waitingForKey = true;
        this.requestKeyframeThrottled();
        return true;
      }
      this.pendingChunks.push({
        w,
        h,
        seq,
        isKey: false,
        isHevc: pktIsHevc,
        codecKind,
        isDualYuv444: pktIsYuv444Dual,
        chunkBytes: new Uint8Array(chunkBytes),
        auxIsKey: preparedAux?.isKey,
        auxChunkBytes: preparedAux?.chunkBytes ?? null,
        enqueuedAt: nowFeed,
      });
      return true;
    }

    return this.submitChunkNow(
      w,
      h,
      seq,
      isKey,
      pktIsHevc,
      pktIsYuv444Dual,
      chunkBytes,
      nowFeed,
      preparedAux,
      codecKind
    );
  }

  private drainPendingChunks() {
    const effectiveMaxInFlight = getEffectiveMaxInFlightDecodes(
      getMaxInFlightHwDecodes(),
      this.hardwareAcceleration,
      this.decodedFramesInCurrentDecoder
    );
    while (
      !this.disposed &&
      !this.waitingForKey &&
      this.pendingChunks.length > 0 &&
      this.decoder &&
      this.decoder.state === "configured" &&
      this.decoder.decodeQueueSize < effectiveMaxInFlight
    ) {
      const next = this.pendingChunks.shift()!;
      if (
        next.w !== this.configuredW ||
        next.h !== this.configuredH ||
        next.isHevc !== this.configuredHevc ||
        next.codecKind !== this.configuredCodecKind
      ) {
        this.pendingChunks.length = 0;
        this.lastFrameQueueWaitMs = 0;
        this.waitingForKey = true;
        this.requestKeyframeThrottled();
        break;
      }
      const nextAux = next.auxChunkBytes
        ? { isKey: Boolean(next.auxIsKey), chunkBytes: next.auxChunkBytes }
        : null;
      const drainNow = performance.now();
      const queueWaitMs =
        next.enqueuedAt !== undefined ? Math.max(0, drainNow - next.enqueuedAt) : 0;
      if (
        !this.submitChunkNow(
          next.w,
          next.h,
          next.seq,
          next.isKey,
          next.isHevc,
          next.isDualYuv444,
          next.chunkBytes,
          drainNow,
          nextAux,
          next.codecKind,
          queueWaitMs
        )
      ) {
        break;
      }
    }
  }

  private submitChunkNow(
    w: number,
    h: number,
    seq: number,
    isKey: boolean,
    pktIsHevc: boolean,
    pktIsDualYuv444: boolean,
    chunkBytes: Uint8Array,
    nowFeed: number,
    preparedAux: { isKey: boolean; chunkBytes: Uint8Array } | null = null,
    codecKind: ActiveVideoCodecKind = pktIsHevc ? "hevc" : "h264",
    queueWaitMs = 0
  ): boolean {
    if (!this.decoder || this.decoder.state !== "configured") {
      this.waitingForKey = true;
      return false;
    }
    const queueAtFeed = this.decoder.decodeQueueSize;
    this.nextChunkPts += 16667;
    const ts = this.nextChunkPts;
    const fedAt = performance.now();
    const interFeedGapMs =
      this.lastFeedAtMs > 0 ? Math.max(0, fedAt - this.lastFeedAtMs) : 0;
    this.lastFeedAtMs = fedAt;
    this.metaByTs.set(ts, {
      w,
      h,
      seq,
      fedAt,
      queueAtFeed,
      interFeedGapMs,
      queueWaitMs,
      isHevc: pktIsHevc,
      codecKind,
      isDualYuv444: pktIsDualYuv444,
    });
    try {
      const chunk = new EncodedVideoChunk({
        type: isKey ? "key" : "delta",
        timestamp: ts,
        data: chunkBytes,
      });
      this.decoder.decode(chunk);
      if (preparedAux && pktIsDualYuv444) {
        this.submitAuxChunkAtTs(seq, preparedAux.isKey, preparedAux.chunkBytes, ts);
      }
      if (this.chunksSinceLastOutput === 0) {
        this.unansweredChunkSince = nowFeed;
      }
      this.chunksSinceLastOutput += 1;
      this.armOutputWatchdog();
    } catch {
      this.pendingChunks.length = 0;
      if (codecKind === "hevc" || codecKind === "av1" || codecKind === "vp9") {
        this.handleAltCodecError(codecKind, true);
        return true;
      }
      if (this.handleH264DecoderError(w, h, true)) {
        return true;
      }
      this.requestKeyframeThrottled();
    }
    return true;
  }

  private closeDecoder(preservePendingMasks = false) {
    this.clearOutputWatchdog();
    this.pendingChunks.length = 0;
    if (this.decoder) {
      try {
        if (this.decoder.state !== "closed") {
          this.decoder.close();
        }
      } catch {
        // ignore
      }
      this.decoder = null;
    }
    this.configuredW = 0;
    this.configuredH = 0;
    this.configuredCodecKind = "h264";
    this.configuredHevc = false;
    this.activeAvcC = null;
    this.queueHighSince = 0;
    this.lastOutputAt = 0;
    this.lastFeedAtMs = 0;
    this.lastFrameQueueWaitMs = 0;
    this.firstChunkFedAt = 0;
    this.fedChunksWithoutOutput = 0;
    this.decodedFramesInCurrentDecoder = 0;
    this.chunksSinceLastOutput = 0;
    this.unansweredChunkSince = 0;
    this.metaByTs.clear();
    if (!preservePendingMasks) {
      this.pendingHybridMasksBySeq.clear();
      this.lastStructuralHevcVps = null;
      this.lastStructuralHevcSps = null;
    }
  }

  public consumeHybridMaskForSeq(seq: number): HybridVideoMaskMeta | null {
    const key = seq >>> 0;
    const meta = this.pendingHybridMasksBySeq.get(key) ?? null;
    if (meta) {
      this.pendingHybridMasksBySeq.delete(key);
    }
    return meta;
  }

  /**
   * Consumes and unions all queued hybrid masks up to `seq` (inclusive, wrap-safe u32)
   * so coalesced/dropped `VideoFrame`s never lose their dirty-tile updates (#63).
   */
  public consumeAccumulatedHybridMaskUpToSeq(seq: number): HybridVideoMaskMeta | null {
    const target = seq >>> 0;
    const matchedKeys: number[] = [];
    for (const k of this.pendingHybridMasksBySeq.keys()) {
      const delta = (target - k) >>> 0;
      if (delta < 0x80000000) {
        matchedKeys.push(k);
      }
    }
    if (matchedKeys.length === 0) return null;
    if (matchedKeys.length === 1) {
      const k = matchedKeys[0];
      const meta = this.pendingHybridMasksBySeq.get(k) ?? null;
      this.pendingHybridMasksBySeq.delete(k);
      return meta;
    }
    // Sort chronologically (oldest -> newest) in wrap-safe u32 order.
    matchedKeys.sort((a, b) => ((target - b) >>> 0) - ((target - a) >>> 0));
    const entries: HybridVideoMaskMeta[] = [];
    for (const k of matchedKeys) {
      const m = this.pendingHybridMasksBySeq.get(k);
      this.pendingHybridMasksBySeq.delete(k);
      if (m) entries.push(m);
    }
    if (entries.length === 0) return null;
    return mergeHybridVideoMasks(entries);
  }

  public dispose() {
    this.disposed = true;
    this.clearOutputWatchdog();
    this.closeAuxDecoder();
    this.closeDecoder();
    this.setLiveYuv444(false);
  }
}
