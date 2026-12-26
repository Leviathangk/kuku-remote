/**
 * Pure-TypeScript zero-allocation decoder for the `kuku-tile` v1 lossless screen tile codec
 * and KuKu-GFX v1 `TilePatchBatch` wire packets (`EXT_ID_GFX_TILE_PATCH_BATCH_V1 = 0x0102`).
 *
 * Mirrors `kuku-remote/tile/src/decoder.rs` byte-for-byte with strict bounds checking and
 * reusable scratch buffers so WebView / browser main threads decode idle-sharpening patches
 * without heap churn or WebAssembly rebuild latency.
 */

export const LIVE_TILE_PATCH_MAGIC = 0x454c4954; // "TILE" LE
export const LIVE_TILE_PATCH_FLAG_RING_GAP = 0x0001;
export const LIVE_TILE_PATCH_FLAG_EPOCH_RESET = 0x0002;
export const EXT_ID_GFX_TILE_PATCH_BATCH_V1 = 0x0102;
export const EXT_ID_GFX_CURSOR_BITMAP_V1 = 0x0103;
export const EXT_ID_GFX_TILE_PATCH_BATCH_V2 = 0x0104;
export const TILE_PATCH_BATCH_V2_FLAG_LZ4 = 0x01;
export const TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE = 0x02;
export const TILE_PATCH_HISTORY_CACHE_SLOTS = 1024;
const TILE_PATCH_V2_OP_DEDUP_RUN_TAG = 0x8000;
const TILE_PATCH_V2_OP_HISTORY_REF_BASE = 0x7800;
const TILE_PATCH_V2_OP_HISTORY_REF_END = 0x7bff;
const TILE_PATCH_V2_OP_ESCAPE_LEN = 0x7fff;
const TILE_PATCH_V2_HEADER_LEN = 16;
const MAX_TILE_PATCH_V2_BODY_BYTES = 4 * 1024 * 1024;
let sharedV2Lz4Scratch = new Uint8Array(64 * 1024);

/**
 * Computes the 10-bit direct-mapped slot index (`FNV-1a 64-bit & 1023`), matching
 * Rust `tile_payload_history_slot` bit-for-bit with zero heap allocations.
 */
export function fnv1a64Slot10(bytes: Uint8Array): number {
  let lo = 0x84222325 | 0;
  for (let i = 0; i < bytes.byteLength; i++) {
    lo = Math.imul(lo ^ bytes[i], 0x000001b3);
  }
  return lo & 1023;
}

/**
 * Synchronized 1024-slot direct-mapped cross-frame tile payload cache (`docs/34` §12.2).
 */
export class KukuTileHistoryCache {
  private readonly slots: Array<Uint8Array | null> = Array.from(
    { length: TILE_PATCH_HISTORY_CACHE_SLOTS },
    () => null
  );

  public clear(): void {
    this.slots.fill(null);
  }

  public get(slot: number): Uint8Array | null {
    if (slot < 0 || slot >= TILE_PATCH_HISTORY_CACHE_SLOTS) return null;
    return this.slots[slot];
  }

  public insert(payload: Uint8Array): number {
    const slot = fnv1a64Slot10(payload);
    // Copy into an owned slice so callers mutating/reusing input views cannot corrupt history.
    this.slots[slot] = payload.slice();
    return slot;
  }
}

export const DEFAULT_TILE_DIM = 64;
export const MAX_TILE_DIM = 128;
export const MAX_TILE_PIXELS = MAX_TILE_DIM * MAX_TILE_DIM;

const FLAG_HAS_ALPHA = 1 << 2;
const FLAG_COMPRESSED = 1 << 1;
const FLAG_IS_64X64 = 1 << 0;

export type KukuTileMode = 0 | 1 | 2 | 3 | 4 | 5 | 6;

export interface DecodedTileInfo {
  width: number;
  height: number;
  mode: KukuTileMode;
  hasAlpha: boolean;
  compressed: boolean;
  /** View into the decoder's reusable RGBA8 buffer (`width * height * 4` bytes). */
  rgba: Uint8ClampedArray;
  /** Optional `Uint8Array` alias over the same decoded bytes to avoid per-tile WebGL2 wrapper allocations. */
  rgbaU8?: Uint8Array;
}

export interface MoveRectOp {
  srcX: number;
  srcY: number;
  width: number;
  height: number;
  dstX: number;
  dstY: number;
}

export interface TilePatchItem {
  gridX: number;
  gridY: number;
  payload: Uint8Array;
}

export interface ParsedTilePatchBatch {
  sourceId: number;
  refFrameSeq: number;
  canvasW: number;
  canvasH: number;
  moveRects: MoveRectOp[];
  patches: TilePatchItem[];
}

export interface HybridVideoMaskMeta {
  colorFlags: number;
  gridCols: number;
  dirtyTileBitmap: Uint8Array;
  isKeyframe: boolean;
}

/**
 * Unions chronologically ordered `HybridVideoMaskMeta` entries so coalesced/dropped
 * `VideoFrame`s never lose dirty-tile regions or keyframe resets (#63).
 */
export function mergeHybridVideoMasks(entries: readonly HybridVideoMaskMeta[]): HybridVideoMaskMeta | null {
  if (entries.length === 0) return null;
  if (entries.length === 1) return entries[0];
  const latest = entries[entries.length - 1];
  const latestLen = latest.dirtyTileBitmap.byteLength;
  for (const e of entries) {
    if (e.isKeyframe || e.gridCols !== latest.gridCols || e.dirtyTileBitmap.byteLength !== latestLen) {
      return { ...latest, isKeyframe: true };
    }
  }
  const unionBitmap = new Uint8Array(latestLen);
  for (const e of entries) {
    const src = e.dirtyTileBitmap;
    for (let i = 0; i < latestLen; i++) {
      unionBitmap[i] |= src[i];
    }
  }
  return {
    ...latest,
    isKeyframe: false,
    dirtyTileBitmap: unionBitmap,
  };
}

export type TileBatchParseErrorReason =
  | "history_cache_miss"
  | "lz4_error"
  | "trailing_bytes"
  | "move_count"
  | "invalid_header"
  | "truncated"
  | "unsupported_version"
  | "invalid_format";

let lastTileBatchParseErrorReason: TileBatchParseErrorReason | null = null;

/**
 * Returns the diagnostic reason for the most recent `parseLiveTilePatchPacket`
 * (or payload parser) failure, or `null` if the last parse succeeded.
 */
export function getLastTileBatchParseErrorReason(): TileBatchParseErrorReason | null {
  return lastTileBatchParseErrorReason;
}

function failTileBatch(reason: TileBatchParseErrorReason): null {
  lastTileBatchParseErrorReason = reason;
  return null;
}

/**
 * Parses a localhost `frame_ws` or Web Worker KuKu-GFX packet framed as:
 * `[LIVE_TILE_PATCH_MAGIC: u32 LE][ext_id: u16 LE][flags: u16 LE][batch_payload...]`.
 */
export function parseLiveTilePatchPacket(
  buf: ArrayBuffer,
  historyCache?: KukuTileHistoryCache
): ParsedTilePatchBatch | null {
  lastTileBatchParseErrorReason = null;
  if (buf.byteLength < 22) return failTileBatch("truncated");
  const dv = new DataView(buf);
  if (dv.getUint32(0, true) !== LIVE_TILE_PATCH_MAGIC) return failTileBatch("invalid_header");
  const extId = dv.getUint16(4, true);
  if (extId === EXT_ID_GFX_TILE_PATCH_BATCH_V1) {
    return parseTilePatchBatchPayload(new Uint8Array(buf, 8));
  }
  if (extId === EXT_ID_GFX_TILE_PATCH_BATCH_V2) {
    return parseTilePatchBatchV2Payload(new Uint8Array(buf, 8), historyCache);
  }
  return failTileBatch("unsupported_version");
}

/**
 * Parses a raw `TilePatchBatch v2` payload (inside `OP_EXT_ENVELOPE` `0x0104`) with optional
 * outer LZ4 raw block decompression, horizontal identical-tile run expansion, and optional
 * cross-frame 1024-slot history cache refs (`0x7800..=0x7BFF`).
 *
 * When LZ4-compressed, the decompressed body is copied once into an immutable batch-owned
 * `Uint8Array` so queued `ParsedTilePatchBatch` objects never alias each other across frames.
 */
export function parseTilePatchBatchV2Payload(
  payload: Uint8Array,
  historyCache?: KukuTileHistoryCache
): ParsedTilePatchBatch | null {
  lastTileBatchParseErrorReason = null;
  if (payload.byteLength < TILE_PATCH_V2_HEADER_LEN) return failTileBatch("truncated");
  const hdv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const sourceId = hdv.getUint16(0, true);
  const refFrameSeq = hdv.getUint32(2, true);
  const canvasW = hdv.getUint16(6, true);
  const canvasH = hdv.getUint16(8, true);
  const batchFlags = payload[10];
  const uncompLen = hdv.getUint32(12, true);
  const allowedFlags = TILE_PATCH_BATCH_V2_FLAG_LZ4 | TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE;
  if ((batchFlags & ~allowedFlags) !== 0) return failTileBatch("invalid_header");
  const useHistory = (batchFlags & TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE) !== 0;
  if (useHistory && !historyCache) return failTileBatch("history_cache_miss");
  if (uncompLen < 4 || uncompLen > MAX_TILE_PATCH_V2_BODY_BYTES) {
    return failTileBatch("invalid_header");
  }

  let body: Uint8Array;
  if ((batchFlags & TILE_PATCH_BATCH_V2_FLAG_LZ4) !== 0) {
    if (sharedV2Lz4Scratch.byteLength < uncompLen) {
      sharedV2Lz4Scratch = new Uint8Array(uncompLen);
    }
    const written = decompressLz4RawBlock(
      payload.subarray(TILE_PATCH_V2_HEADER_LEN),
      sharedV2Lz4Scratch,
      uncompLen
    );
    if (written !== uncompLen) return failTileBatch("lz4_error");
    body = sharedV2Lz4Scratch.slice(0, uncompLen);
  } else {
    const raw = payload.subarray(TILE_PATCH_V2_HEADER_LEN);
    if (raw.byteLength !== uncompLen) {
      return failTileBatch(raw.byteLength > uncompLen ? "trailing_bytes" : "truncated");
    }
    body = raw;
  }

  const dv = new DataView(body.buffer, body.byteOffset, body.byteLength);
  let pos = 0;
  const moveCount = dv.getUint16(pos, true);
  pos += 2;
  if (moveCount > 256) return failTileBatch("move_count");
  if (pos + moveCount * 12 + 2 > body.byteLength) return failTileBatch("truncated");

  const moveRects: MoveRectOp[] = Array.from({ length: moveCount });
  for (let i = 0; i < moveCount; i++) {
    moveRects[i] = {
      srcX: dv.getUint16(pos, true),
      srcY: dv.getUint16(pos + 2, true),
      width: dv.getUint16(pos + 4, true),
      height: dv.getUint16(pos + 6, true),
      dstX: dv.getUint16(pos + 8, true),
      dstY: dv.getUint16(pos + 10, true),
    };
    pos += 12;
  }

  const opCount = dv.getUint16(pos, true);
  pos += 2;
  if (opCount > 4096) return failTileBatch("invalid_format");

  const literals: Uint8Array[] = [];
  const patches: TilePatchItem[] = [];
  for (let i = 0; i < opCount; i++) {
    if (pos + 4 > body.byteLength) return failTileBatch("truncated");
    const gx = body[pos];
    const gy = body[pos + 1];
    const tag = dv.getUint16(pos + 2, true);
    pos += 4;
    if ((tag & TILE_PATCH_V2_OP_DEDUP_RUN_TAG) !== 0) {
      const refSlot = tag & 0x03ff;
      const runLen = ((tag >> 10) & 0x1f) + 1;
      if (refSlot >= literals.length || gx + runLen > 256 || patches.length + runLen > 4096) {
        return failTileBatch("invalid_format");
      }
      const lit = literals[refSlot];
      for (let step = 0; step < runLen; step++) {
        patches.push({ gridX: gx + step, gridY: gy, payload: lit });
      }
    } else if (tag >= TILE_PATCH_V2_OP_HISTORY_REF_BASE && tag <= TILE_PATCH_V2_OP_HISTORY_REF_END) {
      if (!useHistory) return failTileBatch("invalid_format");
      if (!historyCache) return failTileBatch("history_cache_miss");
      const histSlot = tag & 0x03ff;
      const cached = historyCache.get(histSlot);
      if (!cached) return failTileBatch("history_cache_miss");
      if (patches.length >= 4096) return failTileBatch("invalid_format");
      if (literals.length < 1024) {
        literals.push(cached);
      }
      patches.push({ gridX: gx, gridY: gy, payload: cached });
    } else {
      let itemLen = tag;
      if (tag === TILE_PATCH_V2_OP_ESCAPE_LEN) {
        if (pos + 2 > body.byteLength) return failTileBatch("truncated");
        itemLen = dv.getUint16(pos, true);
        pos += 2;
      }
      if (pos + itemLen > body.byteLength) return failTileBatch("truncated");
      if (patches.length >= 4096) return failTileBatch("invalid_format");
      const slice = body.subarray(pos, pos + itemLen);
      pos += itemLen;
      if (useHistory && historyCache) {
        historyCache.insert(slice);
      }
      if (literals.length < 1024) {
        literals.push(slice);
      }
      patches.push({ gridX: gx, gridY: gy, payload: slice });
    }
  }
  if (pos !== body.byteLength) return failTileBatch("trailing_bytes");
  return { sourceId, refFrameSeq, canvasW, canvasH, moveRects, patches };
}

/**
 * Parses a raw `TilePatchBatch` payload (inside `OP_EXT_ENVELOPE` `0x0102`).
 */
export function parseTilePatchBatchPayload(payload: Uint8Array): ParsedTilePatchBatch | null {
  lastTileBatchParseErrorReason = null;
  if (payload.byteLength < 14) return failTileBatch("truncated");
  const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  let pos = 0;
  const sourceId = dv.getUint16(pos, true);
  pos += 2;
  const refFrameSeq = dv.getUint32(pos, true);
  pos += 4;
  const canvasW = dv.getUint16(pos, true);
  pos += 2;
  const canvasH = dv.getUint16(pos, true);
  pos += 2;
  const moveCount = dv.getUint16(pos, true);
  pos += 2;
  if (moveCount > 256) return failTileBatch("move_count");
  if (pos + moveCount * 12 + 2 > payload.byteLength) return failTileBatch("truncated");

  const moveRects: MoveRectOp[] = Array.from({ length: moveCount });
  for (let i = 0; i < moveCount; i++) {
    moveRects[i] = {
      srcX: dv.getUint16(pos, true),
      srcY: dv.getUint16(pos + 2, true),
      width: dv.getUint16(pos + 4, true),
      height: dv.getUint16(pos + 6, true),
      dstX: dv.getUint16(pos + 8, true),
      dstY: dv.getUint16(pos + 10, true),
    };
    pos += 12;
  }

  const patchCount = dv.getUint16(pos, true);
  pos += 2;
  if (patchCount > 4096) return failTileBatch("invalid_format");

  const patches: TilePatchItem[] = Array.from({ length: patchCount });
  for (let i = 0; i < patchCount; i++) {
    if (pos + 4 > payload.byteLength) return failTileBatch("truncated");
    const gridX = payload[pos];
    const gridY = payload[pos + 1];
    const itemLen = dv.getUint16(pos + 2, true);
    pos += 4;
    if (pos + itemLen > payload.byteLength) return failTileBatch("truncated");
    patches[i] = {
      gridX,
      gridY,
      payload: payload.subarray(pos, pos + itemLen),
    };
    pos += itemLen;
  }

  return { sourceId, refFrameSeq, canvasW, canvasH, moveRects, patches };
}

/**
 * Pure LZ4 Raw Block decompressor writing directly into `dst` (returns bytes written or `-1`).
 */
export function decompressLz4RawBlock(src: Uint8Array, dst: Uint8Array, expectedLen: number): number {
  if (expectedLen < 0 || expectedLen > dst.byteLength) return -1;
  let sp = 0;
  let dp = 0;
  const sLen = src.byteLength;

  while (sp < sLen) {
    const token = src[sp++];
    let litLen = token >>> 4;
    if (litLen === 15) {
      let extra = 255;
      while (extra === 255) {
        if (sp >= sLen) return -1;
        extra = src[sp++];
        litLen += extra;
      }
    }
    if (sp + litLen > sLen || dp + litLen > expectedLen) return -1;
    dst.set(src.subarray(sp, sp + litLen), dp);
    sp += litLen;
    dp += litLen;

    if (sp >= sLen) {
      break;
    }
    if (sp + 2 > sLen) return -1;
    const offset = src[sp] | (src[sp + 1] << 8);
    sp += 2;
    if (offset === 0 || offset > dp) return -1;

    let matchLen = (token & 0x0f) + 4;
    if ((token & 0x0f) === 15) {
      let extra = 255;
      while (extra === 255) {
        if (sp >= sLen) return -1;
        extra = src[sp++];
        matchLen += extra;
      }
    }
    if (dp + matchLen > expectedLen) return -1;

    let matchPos = dp - offset;
    for (let i = 0; i < matchLen; i++) {
      dst[dp++] = dst[matchPos++];
    }
  }

  return dp === expectedLen ? dp : -1;
}

function qoiHash(r: number, g: number, b: number, a: number): number {
  return (r * 3 + g * 5 + b * 7 + a * 11) & 63;
}

function packRgba(r: number, g: number, b: number, a: number): number {
  return ((r & 0xff) | ((g & 0xff) << 8) | ((b & 0xff) << 16) | ((a & 0xff) << 24)) >>> 0;
}

export interface ExternalWasmTileDecoder {
  decode(src: Uint8Array): DecodedTileInfo | null;
  decodeStrip?(
    runW: number,
    runH: number,
    tiles: ReadonlyArray<{ localX: number; payload: Uint8Array }>
  ): Uint8Array | null;
  dispose(): void;
}

/**
 * Reusable zero-allocation decoder for `kuku-tile` v1 bitstreams.
 * Supports optional pluggable Rust WASM acceleration (`kuku_web_wasm.wasm`) with zero static
 * bundle coupling so Node tests and default-OFF sessions stay completely dependency-free.
 */
export class KukuTileDecoder {
  private static wasmFactory: (() => Promise<ExternalWasmTileDecoder | null>) | null = null;
  private static readonly pendingWasmWaiters = new Set<KukuTileDecoder>();

  public static registerWasmFactory(
    factory: (() => Promise<ExternalWasmTileDecoder | null>) | null
  ): void {
    KukuTileDecoder.wasmFactory = factory;
    if (factory !== null && KukuTileDecoder.pendingWasmWaiters.size > 0) {
      const waiters = Array.from(KukuTileDecoder.pendingWasmWaiters);
      KukuTileDecoder.pendingWasmWaiters.clear();
      for (const waiter of waiters) {
        if (!waiter.disposed) {
          waiter.requestWasmAcceleration();
        }
      }
    }
  }

  private readonly decompBuf = new Uint8Array(65535);
  private readonly lut = new Uint32Array(256);
  private readonly qoiIndex = new Uint32Array(64);
  private readonly rgbaBuf = new Uint8ClampedArray(MAX_TILE_PIXELS * 4);
  private readonly rgbaU8 = new Uint8Array(this.rgbaBuf.buffer);
  private readonly rgba64Clamped = this.rgbaBuf.subarray(0, 64 * 64 * 4);
  private readonly rgba64U8 = this.rgbaU8.subarray(0, 64 * 64 * 4);
  private readonly rgbaU32 = new Uint32Array(this.rgbaBuf.buffer);
  private wasmAccel: ExternalWasmTileDecoder | null = null;
  private wasmLoading = false;
  private disposed = false;

  public attachWasmAccelerator(accel: ExternalWasmTileDecoder): void {
    if (this.disposed) {
      accel.dispose();
      return;
    }
    KukuTileDecoder.pendingWasmWaiters.delete(this);
    this.wasmAccel?.dispose();
    this.wasmAccel = accel;
  }

  public requestWasmAcceleration(): void {
    if (this.disposed || this.wasmAccel || this.wasmLoading) return;
    const factory = KukuTileDecoder.wasmFactory;
    if (!factory) {
      KukuTileDecoder.pendingWasmWaiters.add(this);
      return;
    }
    KukuTileDecoder.pendingWasmWaiters.delete(this);
    this.wasmLoading = true;
    void factory()
      .then((accel) => {
        if (!accel) return;
        this.attachWasmAccelerator(accel);
      })
      .catch(() => {
        // Silently retain the built-in zero-alloc TypeScript decoder.
      })
      .finally(() => {
        this.wasmLoading = false;
      });
  }

  public isWasmAccelerated(): boolean {
    return this.wasmAccel !== null;
  }

  /**
   * Decodes a horizontal run of contiguous tiles into a single packed `runW * runH * 4` RGBA8
   * buffer using the attached WASM strip C-ABI export when available (returns `null` if unavailable
   * or if the batch exceeds the reusable WASM input slab, letting the caller fall back per-tile).
   */
  public decodeStrip(
    runW: number,
    runH: number,
    tiles: ReadonlyArray<{ localX: number; payload: Uint8Array }>
  ): Uint8Array | null {
    if (!this.wasmAccel?.decodeStrip || tiles.length === 0) return null;
    return this.wasmAccel.decodeStrip(runW, runH, tiles);
  }

  public dispose(): void {
    this.disposed = true;
    KukuTileDecoder.pendingWasmWaiters.delete(this);
    this.wasmAccel?.dispose();
    this.wasmAccel = null;
  }

  public decode(src: Uint8Array): DecodedTileInfo | null {
    if (this.wasmAccel) {
      return this.wasmAccel.decode(src);
    }
    if (src.byteLength === 0) return null;
    const flags = src[0];
    const version = flags >>> 6;
    if (version !== 0) return null;

    const mode = (flags >>> 3) & 0x07;
    if (mode > 6) return null;
    const hasAlpha = (flags & FLAG_HAS_ALPHA) !== 0;
    const compressed = (flags & FLAG_COMPRESSED) !== 0;
    const channels = hasAlpha ? 4 : 3;

    let width: number;
    let height: number;
    let pos: number;
    if ((flags & FLAG_IS_64X64) !== 0) {
      width = 64;
      height = 64;
      pos = 1;
    } else {
      if (src.byteLength < 3) return null;
      width = src[1] + 1;
      height = src[2] + 1;
      pos = 3;
    }
    if (width <= 0 || height <= 0 || width > MAX_TILE_DIM || height > MAX_TILE_DIM) {
      return null;
    }

    const count = width * height;
    const sLen = src.byteLength;
    const out32 = this.rgbaU32;

    if (mode === 0) {
      // Solid
      if (compressed || pos + channels > sLen) return null;
      const a = channels === 4 ? src[pos + 3] : 255;
      const px = packRgba(src[pos], src[pos + 1], src[pos + 2], a);
      out32.fill(px, 0, count);
    } else if (mode === 1) {
      // BiLevel (2 colors, 1-bit LSB-first indices)
      if (pos + channels * 2 > sLen) return null;
      for (let c = 0; c < 2; c++) {
        const a = channels === 4 ? src[pos + 3] : 255;
        this.lut[c] = packRgba(src[pos], src[pos + 1], src[pos + 2], a);
        pos += channels;
      }
      const idxBytes = (count + 7) >>> 3;
      const stream = this.extractPayload(src, pos, idxBytes, compressed);
      if (!stream) return null;
      for (let i = 0; i < count; i++) {
        out32[i] = this.lut[(stream[i >>> 3] >>> (i & 7)) & 1];
      }
    } else if (mode === 2) {
      // Palette4 (3..=4 colors, 2-bit LSB-first)
      const nextPos = this.readPalette(src, pos, channels, 3, 4);
      if (nextPos < 0) return null;
      const palLen = src[pos] + 1;
      pos = nextPos;
      const idxBytes = (count + 3) >>> 2;
      const stream = this.extractPayload(src, pos, idxBytes, compressed);
      if (!stream) return null;
      for (let i = 0; i < count; i++) {
        const idx = (stream[i >>> 2] >>> ((i & 3) * 2)) & 0x03;
        if (idx >= palLen) return null;
        out32[i] = this.lut[idx];
      }
    } else if (mode === 3) {
      // Palette16 (5..=16 colors, 4-bit LSB-first)
      const nextPos = this.readPalette(src, pos, channels, 5, 16);
      if (nextPos < 0) return null;
      const palLen = src[pos] + 1;
      pos = nextPos;
      const idxBytes = (count + 1) >>> 1;
      const stream = this.extractPayload(src, pos, idxBytes, compressed);
      if (!stream) return null;
      for (let i = 0; i < count; i++) {
        const idx = (stream[i >>> 1] >>> ((i & 1) * 4)) & 0x0f;
        if (idx >= palLen) return null;
        out32[i] = this.lut[idx];
      }
    } else if (mode === 4) {
      // Palette256 (17..=256 colors, 8-bit)
      const nextPos = this.readPalette(src, pos, channels, 17, 256);
      if (nextPos < 0) return null;
      const palLen = src[pos] + 1;
      pos = nextPos;
      const stream = this.extractPayload(src, pos, count, compressed);
      if (!stream) return null;
      for (let i = 0; i < count; i++) {
        const idx = stream[i];
        if (idx >= palLen) return null;
        out32[i] = this.lut[idx];
      }
    } else if (mode === 5) {
      // QoiLz4
      let qoi: Uint8Array | null;
      if (compressed) {
        if (pos + 2 > sLen) return null;
        const uncompLen = src[pos] | (src[pos + 1] << 8);
        if (uncompLen > count * 5) return null;
        pos += 2;
        qoi = this.extractPayload(src, pos, uncompLen, true);
      } else {
        if (sLen - pos > count * 5) return null;
        qoi = src.subarray(pos);
      }
      if (!qoi || !this.decodeQoi(qoi, count, hasAlpha)) return null;
    } else {
      // Raw (mode === 6)
      if (compressed || pos + count * channels > sLen) return null;
      for (let i = 0; i < count; i++) {
        const a = channels === 4 ? src[pos + 3] : 255;
        out32[i] = packRgba(src[pos], src[pos + 1], src[pos + 2], a);
        pos += channels;
      }
    }

    const byteLen = count * 4;
    return {
      width,
      height,
      mode: mode as KukuTileMode,
      hasAlpha,
      compressed,
      rgba: byteLen === 16384 ? this.rgba64Clamped : this.rgbaBuf.subarray(0, byteLen),
      rgbaU8: byteLen === 16384 ? this.rgba64U8 : this.rgbaU8.subarray(0, byteLen),
    };
  }

  private readPalette(
    src: Uint8Array,
    pos: number,
    channels: number,
    minLen: number,
    maxLen: number
  ): number {
    if (pos >= src.byteLength) return -1;
    const len = src[pos] + 1;
    if (len < minLen || len > maxLen) return -1;
    let p = pos + 1;
    if (p + len * channels > src.byteLength) return -1;
    for (let i = 0; i < len; i++) {
      const a = channels === 4 ? src[p + 3] : 255;
      this.lut[i] = packRgba(src[p], src[p + 1], src[p + 2], a);
      p += channels;
    }
    return p;
  }

  private extractPayload(
    src: Uint8Array,
    pos: number,
    expectedLen: number,
    compressed: boolean
  ): Uint8Array | null {
    if (expectedLen > this.decompBuf.byteLength) return null;
    if (compressed) {
      const written = decompressLz4RawBlock(src.subarray(pos), this.decompBuf, expectedLen);
      return written === expectedLen ? this.decompBuf.subarray(0, expectedLen) : null;
    }
    if (pos + expectedLen > src.byteLength) return null;
    return src.subarray(pos, pos + expectedLen);
  }

  private decodeQoi(qoi: Uint8Array, count: number, hasAlpha: boolean): boolean {
    const idxTable = this.qoiIndex;
    idxTable.fill(0);
    const out32 = this.rgbaU32;
    let pr = 0;
    let pg = 0;
    let pb = 0;
    let pa = 255;
    let rp = 0;
    let run = 0;
    const qLen = qoi.byteLength;

    for (let i = 0; i < count; i++) {
      if (run > 0) {
        run--;
        out32[i] = packRgba(pr, pg, pb, pa);
        continue;
      }
      if (rp >= qLen) return false;
      const b0 = qoi[rp++];

      if (b0 === 0xfe) {
        if (rp + 3 > qLen) return false;
        pr = qoi[rp++];
        pg = qoi[rp++];
        pb = qoi[rp++];
        const px = packRgba(pr, pg, pb, pa);
        idxTable[qoiHash(pr, pg, pb, pa)] = px;
        out32[i] = px;
      } else if (b0 === 0xff) {
        if (!hasAlpha || rp + 4 > qLen) return false;
        pr = qoi[rp++];
        pg = qoi[rp++];
        pb = qoi[rp++];
        pa = qoi[rp++];
        const px = packRgba(pr, pg, pb, pa);
        idxTable[qoiHash(pr, pg, pb, pa)] = px;
        out32[i] = px;
      } else {
        const tag = b0 & 0xc0;
        if (tag === 0x00) {
          const px = idxTable[b0 & 0x3f];
          const a = (px >>> 24) & 0xff;
          if (!hasAlpha && a !== 255) return false;
          pr = px & 0xff;
          pg = (px >>> 8) & 0xff;
          pb = (px >>> 16) & 0xff;
          pa = a;
          out32[i] = px;
        } else if (tag === 0x40) {
          pr = (pr + (((b0 >>> 4) & 0x03) - 2)) & 0xff;
          pg = (pg + (((b0 >>> 2) & 0x03) - 2)) & 0xff;
          pb = (pb + ((b0 & 0x03) - 2)) & 0xff;
          const px = packRgba(pr, pg, pb, pa);
          idxTable[qoiHash(pr, pg, pb, pa)] = px;
          out32[i] = px;
        } else if (tag === 0x80) {
          if (rp >= qLen) return false;
          const b1 = qoi[rp++];
          const dg = ((b0 & 0x3f) - 32) & 0xff;
          const dr = (dg + (((b1 >>> 4) & 0x0f) - 8)) & 0xff;
          const db = (dg + ((b1 & 0x0f) - 8)) & 0xff;
          pr = (pr + dr) & 0xff;
          pg = (pg + dg) & 0xff;
          pb = (pb + db) & 0xff;
          const px = packRgba(pr, pg, pb, pa);
          idxTable[qoiHash(pr, pg, pb, pa)] = px;
          out32[i] = px;
        } else {
          run = b0 & 0x3f;
          out32[i] = packRgba(pr, pg, pb, pa);
        }
      }
    }
    return true;
  }
}

/**
 * Per-tile sequence watermark rejecting stale cross-channel `TilePatchBatch` items
 * (`docs/34` §4.1). Tracks sharp coverage percentage for the Performance HUD.
 */
export class HybridTileWatermarkTracker {
  private canvasW = 0;
  private canvasH = 0;
  private gridCols = 0;
  private gridRows = 0;
  private watermarks = new Uint32Array(0);
  private sharpMask = new Uint8Array(0);
  private filteredMaskScratch = new Uint8Array(0);
  private sharpCount = 0;

  public reset(): void {
    this.canvasW = 0;
    this.canvasH = 0;
    this.gridCols = 0;
    this.gridRows = 0;
    this.watermarks = new Uint32Array(0);
    this.sharpMask = new Uint8Array(0);
    this.filteredMaskScratch = new Uint8Array(0);
    this.sharpCount = 0;
  }

  public ensureCanvas(width: number, height: number): void {
    if (this.canvasW === width && this.canvasH === height) return;
    this.canvasW = width;
    this.canvasH = height;
    this.gridCols = Math.ceil(width / DEFAULT_TILE_DIM);
    this.gridRows = Math.ceil(height / DEFAULT_TILE_DIM);
    const total = this.gridCols * this.gridRows;
    this.watermarks = new Uint32Array(total);
    this.sharpMask = new Uint8Array(total);
    this.sharpCount = 0;
  }

  /**
   * Equal-Sequence Commutativity Invariant (`docs/34` §4.1):
   * Applies an incoming video frame's dirty bitmap to tile watermarks while returning a filtered
   * mask with any already-sharpened tile whose watermark is `>= seq` cleared to `0`, preventing
   * a companion lossy P-frame arriving after its lossless micro-patch from overwriting sharp pixels.
   * Returns `null` on keyframes or when `dirtyBitmap` is absent (full blit).
   */
  public applyAndFilterVideoMask(
    width: number,
    height: number,
    seq: number,
    isKeyframe: boolean,
    gridColsOpt?: number,
    dirtyBitmap?: Uint8Array | null
  ): Uint8Array | null {
    this.ensureCanvas(width, height);
    const uSeq = seq >>> 0;
    if (isKeyframe || !dirtyBitmap) {
      this.watermarks.fill(uSeq);
      this.sharpMask.fill(0);
      this.sharpCount = 0;
      return null;
    }
    const cols = gridColsOpt && gridColsOpt > 0 ? gridColsOpt : this.gridCols;
    const rowBytes = (cols + 7) >>> 3;
    const needed = rowBytes * this.gridRows;
    if (dirtyBitmap.byteLength < needed) {
      this.onVideoFrame(width, height, seq, false, gridColsOpt, dirtyBitmap);
      return dirtyBitmap;
    }
    if (this.filteredMaskScratch.byteLength < needed) {
      this.filteredMaskScratch = new Uint8Array(needed);
    }
    const out = this.filteredMaskScratch.subarray(0, needed);
    out.set(dirtyBitmap.subarray(0, needed));
    const limCols = Math.min(this.gridCols, cols);
    for (let gy = 0; gy < this.gridRows; gy++) {
      for (let gx = 0; gx < limCols; gx++) {
        const byteIdx = gy * rowBytes + (gx >>> 3);
        const bit = 1 << (gx & 7);
        if ((out[byteIdx] & bit) === 0) continue;
        const idx = gy * this.gridCols + gx;
        if (this.sharpMask[idx] !== 0 && ((this.watermarks[idx] - uSeq) | 0) >= 0) {
          out[byteIdx] &= ~bit;
          continue;
        }
        this.watermarks[idx] = uSeq;
        if (this.sharpMask[idx] !== 0) {
          this.sharpMask[idx] = 0;
          this.sharpCount--;
        }
      }
    }
    return out;
  }

  public onVideoFrame(
    width: number,
    height: number,
    seq: number,
    isKeyframe: boolean,
    gridColsOpt?: number,
    dirtyBitmap?: Uint8Array | null
  ): void {
    this.ensureCanvas(width, height);
    const uSeq = seq >>> 0;
    if (isKeyframe || !dirtyBitmap) {
      this.watermarks.fill(uSeq);
      this.sharpMask.fill(0);
      this.sharpCount = 0;
      return;
    }
    const cols = gridColsOpt && gridColsOpt > 0 ? gridColsOpt : this.gridCols;
    const rowBytes = (cols + 7) >>> 3;
    const limCols = Math.min(this.gridCols, cols);
    for (let gy = 0; gy < this.gridRows; gy++) {
      for (let gx = 0; gx < limCols; gx++) {
        const byteIdx = gy * rowBytes + (gx >>> 3);
        if (byteIdx < dirtyBitmap.byteLength && ((dirtyBitmap[byteIdx] >>> (gx & 7)) & 1) !== 0) {
          const idx = gy * this.gridCols + gx;
          this.watermarks[idx] = uSeq;
          if (this.sharpMask[idx] !== 0) {
            this.sharpMask[idx] = 0;
            this.sharpCount--;
          }
        }
      }
    }
  }

  public shouldApplyTile(
    canvasW: number,
    canvasH: number,
    gridX: number,
    gridY: number,
    refFrameSeq: number
  ): boolean {
    if (this.canvasW !== canvasW || this.canvasH !== canvasH) return false;
    if (gridX < 0 || gridY < 0 || gridX >= this.gridCols || gridY >= this.gridRows) return false;
    const idx = gridY * this.gridCols + gridX;
    const wm = this.watermarks[idx];
    const diff = (refFrameSeq - wm) | 0;
    if (diff < 0) return false;
    this.watermarks[idx] = refFrameSeq >>> 0;
    if (this.sharpMask[idx] === 0) {
      this.sharpMask[idx] = 1;
      this.sharpCount++;
    }
    return true;
  }

  public shouldApplyMoveRect(
    canvasW: number,
    canvasH: number,
    dstX: number,
    dstY: number,
    width: number,
    height: number,
    refFrameSeq: number
  ): boolean {
    if (this.canvasW !== canvasW || this.canvasH !== canvasH || width <= 0 || height <= 0) {
      return false;
    }
    const x0 = Math.max(0, dstX);
    const y0 = Math.max(0, dstY);
    const x1 = Math.min(canvasW, dstX + width);
    const y1 = Math.min(canvasH, dstY + height);
    if (x1 <= x0 || y1 <= y0 || this.gridCols <= 0 || this.gridRows <= 0) return false;
    const gx0 = x0 >>> 6;
    const gy0 = y0 >>> 6;
    const gx1 = Math.min(this.gridCols - 1, (x1 - 1) >>> 6);
    const gy1 = Math.min(this.gridRows - 1, (y1 - 1) >>> 6);
    for (let gy = gy0; gy <= gy1; gy++) {
      for (let gx = gx0; gx <= gx1; gx++) {
        const wm = this.watermarks[gy * this.gridCols + gx];
        const diff = (refFrameSeq - wm) | 0;
        if (diff < 0 || (wm !== 0 && diff === 0)) return false;
      }
    }
    const uSeq = refFrameSeq >>> 0;
    for (let gy = gy0; gy <= gy1; gy++) {
      for (let gx = gx0; gx <= gx1; gx++) {
        const idx = gy * this.gridCols + gx;
        this.watermarks[idx] = uSeq;
        if (this.sharpMask[idx] === 1) {
          this.sharpMask[idx] = 0;
          if (this.sharpCount > 0) this.sharpCount--;
        }
      }
    }
    return true;
  }

  public getSharpCoveragePct(): number {
    const total = this.sharpMask.byteLength;
    if (total === 0) return 0;
    return Math.round((this.sharpCount * 1000) / total) / 10;
  }
}

export interface ParsedCursorBitmapPacket {
  sourceId: number;
  shapeHashHex: string;
  hotX: number;
  hotY: number;
  relativeHint: boolean;
  width: number;
  height: number;
  tilePayload: Uint8Array;
}

const CURSOR_HOT_X_FLAG_RELATIVE_HINT = 0x8000;

/**
 * Parses a localhost `frame_ws` / Web Worker KuKu-GFX custom cursor bitmap packet
 * (`EXT_ID_GFX_CURSOR_BITMAP_V1 = 0x0103`), framed as:
 * `[LIVE_TILE_PATCH_MAGIC: u32 LE][ext_id: u16 LE][flags: u16 LE][source_id: u16][shape_hash: u64][hot_x: u16][hot_y: u16][width: u16][height: u16][tile_len: u16][tile_payload...]`.
 */
export function parseLiveCursorBitmapPacket(buf: ArrayBuffer): ParsedCursorBitmapPacket | null {
  if (buf.byteLength < 28) return null;
  const dv = new DataView(buf);
  if (dv.getUint32(0, true) !== LIVE_TILE_PATCH_MAGIC) return null;
  if (dv.getUint16(4, true) !== EXT_ID_GFX_CURSOR_BITMAP_V1) return null;
  const sourceId = dv.getUint16(8, true);
  let shapeHashHex = "";
  for (let i = 7; i >= 0; i--) {
    shapeHashHex += dv.getUint8(10 + i).toString(16).padStart(2, "0");
  }
  const rawHotX = dv.getUint16(18, true);
  const relativeHint = (rawHotX & CURSOR_HOT_X_FLAG_RELATIVE_HINT) !== 0;
  const hotX = rawHotX & ~CURSOR_HOT_X_FLAG_RELATIVE_HINT;
  const hotY = dv.getUint16(20, true);
  const width = dv.getUint16(22, true);
  const height = dv.getUint16(24, true);
  const tileLen = dv.getUint16(26, true);
  if (width < 1 || width > 256 || height < 1 || height > 256) return null;
  if (buf.byteLength < 28 + tileLen) return null;
  return {
    sourceId,
    shapeHashHex,
    hotX,
    hotY,
    relativeHint,
    width,
    height,
    tilePayload: new Uint8Array(buf, 28, tileLen),
  };
}

let pngCrc32Table: Uint32Array | null = null;

function crc32Bytes(data: Uint8Array): number {
  if (!pngCrc32Table) {
    const tbl = new Uint32Array(256);
    for (let i = 0; i < 256; i++) {
      let c = i;
      for (let j = 0; j < 8; j++) {
        c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      }
      tbl[i] = c >>> 0;
    }
    pngCrc32Table = tbl;
  }
  let crc = 0xffffffff;
  for (let i = 0; i < data.byteLength; i++) {
    crc = pngCrc32Table[(crc ^ data[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function adler32Bytes(data: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (let i = 0; i < data.byteLength; i++) {
    a = (a + data[i]) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}

const B64_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function bytesToBase64(bytes: Uint8Array): string {
  if (typeof btoa === "function") {
    let bin = "";
    for (let i = 0; i < bytes.byteLength; i++) {
      bin += String.fromCharCode(bytes[i]);
    }
    return btoa(bin);
  }
  let out = "";
  for (let i = 0; i < bytes.byteLength; i += 3) {
    const b0 = bytes[i];
    const b1 = i + 1 < bytes.byteLength ? bytes[i + 1] : 0;
    const b2 = i + 2 < bytes.byteLength ? bytes[i + 2] : 0;
    const triple = (b0 << 16) | (b1 << 8) | b2;
    out += B64_CHARS[(triple >>> 18) & 63];
    out += B64_CHARS[(triple >>> 12) & 63];
    out += i + 1 < bytes.byteLength ? B64_CHARS[(triple >>> 6) & 63] : "=";
    out += i + 2 < bytes.byteLength ? B64_CHARS[triple & 63] : "=";
  }
  return out;
}

function makePngChunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.byteLength);
  const dv = new DataView(out.buffer);
  dv.setUint32(0, data.byteLength, false);
  for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i);
  out.set(data, 8);
  const crc = crc32Bytes(out.subarray(4, 8 + data.byteLength));
  dv.setUint32(8 + data.byteLength, crc, false);
  return out;
}

/**
 * Zero-dependency pure-TypeScript RGBA8 -> PNG `data:image/png;base64,...` encoder
 * using zlib stored DEFLATE blocks (ideal for small `<= 256x256` custom hardware cursors).
 */
export function encodeRgbaToPngDataUrl(
  width: number,
  height: number,
  rgba: Uint8Array | Uint8ClampedArray
): string {
  const rowBytes = width * 4;
  const rawScanlines = new Uint8Array(height * (1 + rowBytes));
  for (let y = 0; y < height; y++) {
    const dstOff = y * (1 + rowBytes);
    rawScanlines[dstOff] = 0; // filter type None
    rawScanlines.set(rgba.subarray(y * rowBytes, (y + 1) * rowBytes), dstOff + 1);
  }

  const maxBlock = 65535;
  const blockCount = Math.max(1, Math.ceil(rawScanlines.byteLength / maxBlock));
  const zlibLen = 2 + rawScanlines.byteLength + blockCount * 5 + 4;
  const zlib = new Uint8Array(zlibLen);
  zlib[0] = 0x78;
  zlib[1] = 0x01;
  let zp = 2;
  let rp = 0;
  for (let b = 0; b < blockCount; b++) {
    const remaining = rawScanlines.byteLength - rp;
    const len = Math.min(maxBlock, remaining);
    const isFinal = b === blockCount - 1 ? 1 : 0;
    zlib[zp++] = isFinal;
    zlib[zp++] = len & 0xff;
    zlib[zp++] = (len >>> 8) & 0xff;
    const nlen = ~len & 0xffff;
    zlib[zp++] = nlen & 0xff;
    zlib[zp++] = (nlen >>> 8) & 0xff;
    zlib.set(rawScanlines.subarray(rp, rp + len), zp);
    zp += len;
    rp += len;
  }
  const adler = adler32Bytes(rawScanlines);
  new DataView(zlib.buffer).setUint32(zp, adler, false);

  const ihdr = new Uint8Array(13);
  const idv = new DataView(ihdr.buffer);
  idv.setUint32(0, width, false);
  idv.setUint32(4, height, false);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const sig = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
  const cIhdr = makePngChunk("IHDR", ihdr);
  const cIdat = makePngChunk("IDAT", zlib);
  const cIend = makePngChunk("IEND", new Uint8Array(0));

  const png = new Uint8Array(sig.byteLength + cIhdr.byteLength + cIdat.byteLength + cIend.byteLength);
  let off = 0;
  png.set(sig, off);
  off += sig.byteLength;
  png.set(cIhdr, off);
  off += cIhdr.byteLength;
  png.set(cIdat, off);
  off += cIdat.byteLength;
  png.set(cIend, off);
  return `data:image/png;base64,${bytesToBase64(png)}`;
}

/**
 * 32-entry LRU cache mapping `shape_hash` to CSS `url("data:image/png;base64,...") hotX hotY, auto`
 * strings for `EXT_ID_GFX_CURSOR_BITMAP_V1` (`0x0103`).
 */
export class KukuCursorBitmapLruCache {
  private readonly maxEntries: number;
  private readonly entries = new Map<string, string>();
  private decoder: KukuTileDecoder | null = null;

  constructor(maxEntries = 32) {
    this.maxEntries = Math.max(1, maxEntries);
  }

  public get size(): number {
    return this.entries.size;
  }

  public clear(): void {
    this.entries.clear();
  }

  public dispose(): void {
    this.decoder?.dispose();
    this.decoder = null;
    this.entries.clear();
  }

  public has(shapeHashHex: string): boolean {
    return this.entries.has(shapeHashHex);
  }

  public resolveCssCursor(
    packet: ParsedCursorBitmapPacket,
    decoder?: KukuTileDecoder
  ): string | null {
    const existing = this.entries.get(packet.shapeHashHex);
    if (existing !== undefined) {
      // Refresh LRU recency.
      this.entries.delete(packet.shapeHashHex);
      this.entries.set(packet.shapeHashHex, existing);
      return existing;
    }
    const dec = decoder ?? (this.decoder ??= new KukuTileDecoder());
    const decoded = dec.decode(packet.tilePayload);
    if (!decoded || decoded.width !== packet.width || decoded.height !== packet.height) {
      return null;
    }
    const dataUrl = encodeRgbaToPngDataUrl(decoded.width, decoded.height, decoded.rgba);
    const hotX = Math.min(packet.hotX, Math.max(0, packet.width - 1));
    const hotY = Math.min(packet.hotY, Math.max(0, packet.height - 1));
    const css = `url("${dataUrl}") ${hotX} ${hotY}, auto`;
    if (this.entries.size >= this.maxEntries) {
      const oldestKey = this.entries.keys().next().value;
      if (oldestKey !== undefined) {
        this.entries.delete(oldestKey);
      }
    }
    this.entries.set(packet.shapeHashHex, css);
    return css;
  }
}
