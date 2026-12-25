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
  EXT_ID_GFX_CURSOR_BITMAP_V1,
  EXT_ID_GFX_TILE_PATCH_BATCH_V1,
  EXT_ID_GFX_TILE_PATCH_BATCH_V2,
  HybridTileWatermarkTracker,
  KukuCursorBitmapLruCache,
  KukuTileDecoder,
  KukuTileHistoryCache,
  LIVE_TILE_PATCH_MAGIC,
  TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE,
  TILE_PATCH_BATCH_V2_FLAG_LZ4,
  decompressLz4RawBlock,
  encodeRgbaToPngDataUrl,
  fnv1a64Slot10,
  getLastTileBatchParseErrorReason,
  mergeHybridVideoMasks,
  parseLiveCursorBitmapPacket,
  parseLiveTilePatchPacket,
} from "./kukuTileDecoder.ts";

function buildLz4LiteralBlock(literals: Uint8Array): Uint8Array {
  const out: number[] = [];
  if (literals.length < 15) {
    out.push(literals.length << 4);
  } else {
    out.push(0xf0);
    let rem = literals.length - 15;
    while (rem >= 255) {
      out.push(255);
      rem -= 255;
    }
    out.push(rem);
  }
  for (const b of literals) out.push(b);
  return new Uint8Array(out);
}

void describe("kukuTileDecoder", () => {
  void it("decodes Solid opaque 64x64 tile in 4 bytes", () => {
    const dec = new KukuTileDecoder();
    const pkt = new Uint8Array([0b00_000_0_0_1, 30, 40, 50]);
    const info = dec.decode(pkt);
    assert.ok(info !== null);
    assert.equal(info.width, 64);
    assert.equal(info.height, 64);
    assert.equal(info.mode, 0);
    assert.equal(info.hasAlpha, false);
    assert.equal(info.rgba.byteLength, 64 * 64 * 4);
    assert.deepEqual(Array.from(info.rgba.subarray(0, 8)), [30, 40, 50, 255, 30, 40, 50, 255]);
  });

  void it("decodes BiLevel 64x64 uncompressed and LZ4-compressed tiles", () => {
    const dec = new KukuTileDecoder();
    const idx = new Uint8Array(512);
    idx[0] = 0b0000_0101;
    const raw = new Uint8Array(1 + 6 + idx.length);
    raw[0] = (1 << 3) | 1;
    raw.set([10, 20, 30, 200, 210, 220], 1);
    raw.set(idx, 7);
    const infoRaw = dec.decode(raw);
    assert.ok(infoRaw !== null);
    assert.equal(infoRaw.mode, 1);
    assert.deepEqual(Array.from(infoRaw.rgba.subarray(0, 16)), [
      200, 210, 220, 255, 10, 20, 30, 255, 200, 210, 220, 255, 10, 20, 30, 255,
    ]);

    // LZ4 compressed using a match repeating 0x00 bytes (1 lit + (4 + 15 + 255 + 237) match = 512 bytes)
    const lz4Match = new Uint8Array([0x1f, 0x00, 0x01, 0x00, 0xff, 0xed]);
    const decomp = new Uint8Array(512);
    assert.equal(decompressLz4RawBlock(lz4Match, decomp, 512), 512);
    assert.equal(decomp[0], 0);
    assert.equal(decomp[511], 0);
    const comp = new Uint8Array(1 + 6 + lz4Match.length);
    comp[0] = (1 << 3) | (1 << 1) | 1;
    comp.set([10, 20, 30, 200, 210, 220], 1);
    comp.set(lz4Match, 7);
    const infoComp = dec.decode(comp);
    assert.ok(infoComp !== null);
    assert.equal(infoComp.compressed, true);
    assert.equal(infoComp.rgba[0], 10);
    assert.equal(infoComp.rgba[3], 255);
  });

  void it("decodes Palette4, Palette16, Palette256, and non-64x64 edge tile 64x56", () => {
    const dec = new KukuTileDecoder();

    const p4 = new Uint8Array([
      2 << 3,
      3,
      0,
      3,
      1, 2, 3,
      4, 5, 6,
      7, 8, 9,
      10, 11, 12,
      0b11_10_01_00,
    ]);
    const r4 = dec.decode(p4);
    assert.ok(r4 !== null);
    assert.equal(r4.mode, 2);
    assert.equal(r4.width, 4);
    assert.equal(r4.height, 1);
    assert.deepEqual(Array.from(r4.rgba), [
      1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255,
    ]);

    const p16Header = [3 << 3, 63, 55, 4];
    const p16Pal = [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4];
    const p16Idx = new Uint8Array((64 * 56) / 2);
    p16Idx[0] = 0x42;
    const p16 = new Uint8Array(p16Header.length + p16Pal.length + p16Idx.length);
    p16.set(p16Header, 0);
    p16.set(p16Pal, p16Header.length);
    p16.set(p16Idx, p16Header.length + p16Pal.length);
    const r16 = dec.decode(p16);
    assert.ok(r16 !== null);
    assert.equal(r16.width, 64);
    assert.equal(r16.height, 56);
    assert.deepEqual(Array.from(r16.rgba.subarray(0, 8)), [2, 2, 2, 255, 4, 4, 4, 255]);

    const p256 = new Uint8Array(3 + 1 + 17 * 3 + 17);
    p256[0] = 4 << 3;
    p256[1] = 16;
    p256[2] = 0;
    p256[3] = 16;
    for (let i = 0; i < 17; i++) {
      p256[4 + i * 3] = i;
      p256[4 + i * 3 + 1] = i * 2;
      p256[4 + i * 3 + 2] = i * 3;
      p256[4 + 17 * 3 + i] = i;
    }
    const r256 = dec.decode(p256);
    assert.ok(r256 !== null);
    assert.equal(r256.mode, 4);
    assert.deepEqual(Array.from(r256.rgba.subarray(16 * 4, 17 * 4)), [16, 32, 48, 255]);
  });

  void it("decodes QoiLz4 honoring initial [0,0,0,255] run and rejects uninit index on opaque", () => {
    const dec = new KukuTileDecoder();
    const qoiRun = new Uint8Array([0xc1]);
    const lz4 = buildLz4LiteralBlock(qoiRun);
    const pkt = new Uint8Array([
      (5 << 3) | (1 << 1),
      1,
      0,
      qoiRun.length,
      0,
      ...lz4,
    ]);
    const info = dec.decode(pkt);
    assert.ok(info !== null);
    assert.equal(info.mode, 5);
    assert.deepEqual(Array.from(info.rgba), [0, 0, 0, 255, 0, 0, 0, 255]);

    const bad = new Uint8Array([5 << 3, 0, 0, 0x00]);
    assert.equal(dec.decode(bad), null);

    const rawAlpha = new Uint8Array([(6 << 3) | (1 << 2), 0, 0, 12, 34, 56, 78]);
    const infoRaw = dec.decode(rawAlpha);
    assert.ok(infoRaw !== null);
    assert.deepEqual(Array.from(infoRaw.rgba), [12, 34, 56, 78]);
  });

  void it("rejects malformed headers and parses TilePatchBatch wire packet", () => {
    const dec = new KukuTileDecoder();
    assert.equal(dec.decode(new Uint8Array([])), null);
    assert.equal(dec.decode(new Uint8Array([0b01_000_0_0_1, 0, 0, 0])), null);
    assert.equal(dec.decode(new Uint8Array([0b00_111_0_0_1, 0, 0, 0])), null);
    assert.equal(dec.decode(new Uint8Array([0b00_000_0_1_1, 0, 0, 0])), null);

    const tile = new Uint8Array([0b00_000_0_0_1, 9, 8, 7]);
    const buf = new ArrayBuffer(8 + 14 + 4 + tile.length);
    const dv = new DataView(buf);
    dv.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
    dv.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V1, true);
    dv.setUint16(6, 0, true);
    dv.setUint16(8, 0, true);
    dv.setUint32(10, 42, true);
    dv.setUint16(14, 1920, true);
    dv.setUint16(16, 1080, true);
    dv.setUint16(18, 0, true);
    dv.setUint16(20, 1, true);
    dv.setUint8(22, 3);
    dv.setUint8(23, 5);
    dv.setUint16(24, tile.length, true);
    new Uint8Array(buf, 26).set(tile);

    const parsed = parseLiveTilePatchPacket(buf);
    assert.ok(parsed !== null);
    assert.equal(parsed.refFrameSeq, 42);
    assert.equal(parsed.canvasW, 1920);
    assert.equal(parsed.patches.length, 1);
    assert.equal(parsed.patches[0].gridX, 3);
    assert.equal(parsed.patches[0].gridY, 5);
  });

  void it("enforces per-tile sequence watermark and tracks sharp coverage", () => {
    const wm = new HybridTileWatermarkTracker();
    wm.onVideoFrame(128, 64, 10, true);
    assert.equal(wm.getSharpCoveragePct(), 0);

    const mask = new Uint8Array([0b0000_0010]);
    wm.onVideoFrame(128, 64, 12, false, 2, mask);

    assert.equal(wm.shouldApplyTile(128, 64, 1, 0, 11), false);
    assert.equal(wm.shouldApplyTile(128, 64, 0, 0, 10), true);
    assert.equal(wm.getSharpCoveragePct(), 50);
    assert.equal(wm.shouldApplyTile(128, 64, 1, 0, 12), true);
    assert.equal(wm.getSharpCoveragePct(), 100);
    assert.equal(wm.shouldApplyTile(64, 64, 0, 0, 999), false);
  });

  void it("survives 20 consecutive hot-toggle cycles resetting and re-seeding watermarks", () => {
    const wm = new HybridTileWatermarkTracker();
    for (let cycle = 1; cycle <= 20; cycle++) {
      wm.reset();
      assert.equal(wm.getSharpCoveragePct(), 0);
      wm.onVideoFrame(128, 64, cycle * 10, true);
      assert.equal(wm.shouldApplyTile(128, 64, 0, 0, cycle * 10 - 1), false);
      assert.equal(wm.shouldApplyTile(128, 64, 0, 0, cycle * 10), true);
      assert.equal(wm.getSharpCoveragePct(), 50);
      assert.equal(wm.shouldApplyTile(128, 64, 1, 0, cycle * 10), true);
      assert.equal(wm.getSharpCoveragePct(), 100);
    }
  });

  void it("parses EXT_ID_GFX_CURSOR_BITMAP_V1, encodes PNG data URL, and enforces 32-entry LRU", () => {
    const buildCursorPkt = (hashLow: number, r: number, g: number, b: number): ArrayBuffer => {
      // Non-64x64 2x2 Solid RGBA tile (flags = 0b00_000_0_0_0, w-1=1, h-1=1, r, g, b)
      const tile = new Uint8Array([0x00, 1, 1, r, g, b]);
      const buf = new ArrayBuffer(28 + tile.length);
      const dv = new DataView(buf);
      dv.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
      dv.setUint16(4, EXT_ID_GFX_CURSOR_BITMAP_V1, true);
      dv.setUint16(6, 0, true);
      dv.setUint16(8, 0, true); // source_id
      dv.setUint32(10, hashLow >>> 0, true); // shape_hash low u32
      dv.setUint32(14, 0, true); // shape_hash high u32
      dv.setUint16(18, 0x8001, true); // hot_x = 1 with relative hint bit
      dv.setUint16(20, 1, true); // hot_y = 1
      dv.setUint16(22, 2, true); // width
      dv.setUint16(24, 2, true); // height
      dv.setUint16(26, tile.length, true);
      new Uint8Array(buf, 28).set(tile);
      return buf;
    };

    const url = encodeRgbaToPngDataUrl(2, 2, new Uint8Array(16).fill(255));
    assert.ok(url.startsWith("data:image/png;base64,"));

    const cache = new KukuCursorBitmapLruCache(32);
    const p1 = parseLiveCursorBitmapPacket(buildCursorPkt(1, 10, 20, 30));
    assert.ok(p1 !== null);
    assert.equal(p1.hotX, 1);
    assert.equal(p1.hotY, 1);
    assert.equal(p1.relativeHint, true);
    const css1 = cache.resolveCssCursor(p1);
    assert.ok(css1 !== null && css1.startsWith('url("data:image/png;base64,') && css1.endsWith(") 1 1, auto"));

    for (let i = 2; i <= 32; i++) {
      const pi = parseLiveCursorBitmapPacket(buildCursorPkt(i, i, 0, 0));
      assert.ok(pi !== null);
      assert.ok(cache.resolveCssCursor(pi) !== null);
    }
    assert.equal(cache.size, 32);

    // Touch hash 1 so hash 2 becomes the LRU victim.
    assert.equal(cache.resolveCssCursor(p1), css1);

    for (let i = 33; i <= 36; i++) {
      const pi = parseLiveCursorBitmapPacket(buildCursorPkt(i, i, 50, 0));
      assert.ok(pi !== null);
      assert.ok(cache.resolveCssCursor(pi) !== null);
    }
    assert.equal(cache.size, 32);
    assert.equal(cache.has(p1.shapeHashHex), true);
    const p2 = parseLiveCursorBitmapPacket(buildCursorPkt(2, 2, 0, 0));
    assert.ok(p2 !== null);
    assert.equal(cache.has(p2.shapeHashHex), false);
    cache.dispose();
  });

  void it("delegates decode to attached WASM accelerator and disposes cleanly", () => {
    const dec = new KukuTileDecoder();
    assert.equal(dec.isWasmAccelerated(), false);
    let calls = 0;
    let disposedCount = 0;
    const fakeRgba = new Uint8ClampedArray(64 * 64 * 4).fill(9);
    dec.attachWasmAccelerator({
      decode: () => {
        calls++;
        return {
          width: 64,
          height: 64,
          mode: 0,
          hasAlpha: false,
          compressed: false,
          rgba: fakeRgba,
        };
      },
      dispose: () => {
        disposedCount++;
      },
    });
    assert.equal(dec.isWasmAccelerated(), true);
    const out = dec.decode(new Uint8Array([0b00_000_0_0_1, 1, 2, 3]));
    assert.ok(out !== null);
    assert.equal(calls, 1);
    assert.equal(out.rgba, fakeRgba);
    dec.dispose();
    assert.equal(dec.isWasmAccelerated(), false);
    assert.equal(disposedCount, 1);
  });

  void it("auto-attaches WASM accelerator when registerWasmFactory resolves after requestWasmAcceleration", async () => {
    KukuTileDecoder.registerWasmFactory(null);
    const dec = new KukuTileDecoder();
    let calls = 0;
    const fakeRgba = new Uint8ClampedArray(64 * 64 * 4).fill(42);
    const fakeU8 = new Uint8Array(fakeRgba.buffer);

    try {
      // Simulate session requesting WASM acceleration before dynamic import finishes.
      dec.requestWasmAcceleration();
      assert.equal(dec.isWasmAccelerated(), false);

      KukuTileDecoder.registerWasmFactory(async () => ({
        decode: () => {
          calls++;
          return {
            width: 64,
            height: 64,
            mode: 0,
            hasAlpha: false,
            compressed: false,
            rgba: fakeRgba,
            rgbaU8: fakeU8,
          };
        },
        dispose: () => {},
      }));

      // Flush microtask queue so the registered factory promise resolves.
      await new Promise<void>((resolve) => queueMicrotask(() => resolve()));
      await new Promise<void>((resolve) => queueMicrotask(() => resolve()));

      assert.equal(dec.isWasmAccelerated(), true);
      const out = dec.decode(new Uint8Array([0b00_000_0_0_1, 1, 2, 3]));
      assert.ok(out !== null);
      assert.equal(calls, 1);
      assert.equal(out.rgba, fakeRgba);
      assert.equal(out.rgbaU8, fakeU8);
    } finally {
      dec.dispose();
      KukuTileDecoder.registerWasmFactory(null);
    }
  });

  void it("preserves equal-sequence sharp tiles in applyAndFilterVideoMask", () => {
    const wm = new HybridTileWatermarkTracker();
    // Keyframe seq=10 on 256x128 (4x2 tiles)
    assert.equal(wm.applyAndFilterVideoMask(256, 128, 10, true, 4, null), null);
    assert.equal(wm.getSharpCoveragePct(), 0);

    // Companion micro-patch for tile (0,0) at seq=11 arrives BEFORE VideoFrame(seq=11)
    assert.equal(wm.shouldApplyTile(256, 128, 0, 0, 11), true);
    assert.ok(wm.getSharpCoveragePct() > 0);

    // Companion VideoFrame(seq=11) marks tiles (0,0) and (1,0) dirty -> (0,0) must be masked OFF!
    const rawMask = new Uint8Array([0b0000_0011, 0b0000_0000]);
    const filtered = wm.applyAndFilterVideoMask(256, 128, 11, false, 4, rawMask);
    assert.ok(filtered !== null);
    assert.equal(filtered[0], 0b0000_0010);
    assert.equal(filtered[1], 0);
    assert.equal(rawMask[0], 0b0000_0011, "caller mask must not be mutated");
    assert.ok(wm.getSharpCoveragePct() > 0, "equal-seq video frame must preserve sharp tile");

    // Strictly newer VideoFrame(seq=12) MUST overwrite tile (0,0)
    const filteredNewer = wm.applyAndFilterVideoMask(256, 128, 12, false, 4, rawMask);
    assert.ok(filteredNewer !== null);
    assert.equal(filteredNewer[0], 0b0000_0011);
    assert.equal(wm.getSharpCoveragePct(), 0);
  });

  void it("parses TilePatchBatch v2 (0x0104) with dedup runs, moveRects, LZ4, and non-aliasing", () => {
    const buildV2Packet = (refSeq: number, rgb: [number, number, number], useLz4: boolean) => {
      // body: move_count(1) + moveRect(12) + op_count(2) + literal solid(4+4) + dedup run(4, len=3)
      const body = new Uint8Array(2 + 12 + 2 + 8 + 4);
      const bdv = new DataView(body.buffer);
      let bp = 0;
      bdv.setUint16(bp, 1, true);
      bp += 2;
      bdv.setUint16(bp, 0, true);
      bdv.setUint16(bp + 2, 64, true);
      bdv.setUint16(bp + 4, 256, true);
      bdv.setUint16(bp + 6, 128, true);
      bdv.setUint16(bp + 8, 0, true);
      bdv.setUint16(bp + 10, 0, true);
      bp += 12;
      bdv.setUint16(bp, 2, true);
      bp += 2;
      // Literal Solid 64x64 at (0, 0)
      body[bp++] = 0;
      body[bp++] = 0;
      bdv.setUint16(bp, 4, true);
      bp += 2;
      body[bp++] = 0b00_000_0_0_1;
      body[bp++] = rgb[0];
      body[bp++] = rgb[1];
      body[bp++] = rgb[2];
      // Dedup run of length 3 starting at (1, 0) referencing slot 0
      body[bp++] = 1;
      body[bp++] = 0;
      bdv.setUint16(bp, 0x8000 | ((3 - 1) << 10) | 0, true);

      const wireBody = useLz4 ? buildLz4LiteralBlock(body) : body;
      const pkt = new ArrayBuffer(8 + 16 + wireBody.byteLength);
      const dv = new DataView(pkt);
      dv.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
      dv.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V2, true);
      dv.setUint16(6, 0, true);
      dv.setUint16(8, 0, true); // sourceId
      dv.setUint32(10, refSeq, true);
      dv.setUint16(14, 256, true);
      dv.setUint16(16, 128, true);
      new Uint8Array(pkt)[18] = useLz4 ? TILE_PATCH_BATCH_V2_FLAG_LZ4 : 0;
      new Uint8Array(pkt)[19] = 0;
      dv.setUint32(20, body.byteLength, true);
      new Uint8Array(pkt, 24).set(wireBody);
      return pkt;
    };

    const pUncomp = parseLiveTilePatchPacket(buildV2Packet(10, [10, 20, 30], false));
    assert.ok(pUncomp !== null);
    assert.equal(pUncomp.refFrameSeq, 10);
    assert.equal(pUncomp.moveRects.length, 1);
    assert.equal(pUncomp.patches.length, 4);
    assert.deepEqual(
      pUncomp.patches.map((t) => [t.gridX, t.gridY]),
      [
        [0, 0],
        [1, 0],
        [2, 0],
        [3, 0],
      ]
    );

    // Parse TWO consecutive LZ4 v2 packets before inspecting payloads to verify zero scratch aliasing.
    const pLz4A = parseLiveTilePatchPacket(buildV2Packet(11, [11, 22, 33], true));
    const pLz4B = parseLiveTilePatchPacket(buildV2Packet(12, [99, 88, 77], true));
    assert.ok(pLz4A !== null && pLz4B !== null);
    assert.deepEqual(Array.from(pLz4A.patches[3].payload), [1, 11, 22, 33]);
    assert.deepEqual(Array.from(pLz4B.patches[3].payload), [1, 99, 88, 77]);

    // Malformed v2: bad ref_slot (0 with no literals) must return null without throwing.
    const bad = new ArrayBuffer(8 + 16 + 8);
    const bdv = new DataView(bad);
    bdv.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
    bdv.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V2, true);
    bdv.setUint32(20, 8, true);
    bdv.setUint16(26, 1, true); // op_count = 1
    bdv.setUint16(30, 0x8000, true); // ref_slot = 0 with 0 literals
    assert.equal(parseLiveTilePatchPacket(bad), null);
  });

  void it("merges coalesced HybridVideoMaskMeta entries without losing dirty tiles or keyframes", () => {
    const m1 = { colorFlags: 1, gridCols: 4, dirtyTileBitmap: new Uint8Array([0b0000_0101]), isKeyframe: false };
    const m2 = { colorFlags: 1, gridCols: 4, dirtyTileBitmap: new Uint8Array([0b0000_1010]), isKeyframe: false };
    const merged = mergeHybridVideoMasks([m1, m2]);
    assert.ok(merged !== null);
    assert.equal(merged.isKeyframe, false);
    assert.deepEqual(Array.from(merged.dirtyTileBitmap), [0b0000_1111]);

    // If an earlier dropped frame was a keyframe, preserve full keyframe reset!
    const kf = { colorFlags: 1, gridCols: 4, dirtyTileBitmap: new Uint8Array([0]), isKeyframe: true };
    const mergedKf = mergeHybridVideoMasks([kf, m2]);
    assert.ok(mergedKf !== null);
    assert.equal(mergedKf.isKeyframe, true);

    // If grid dimensions changed, promote to keyframe reset!
    const resized = { colorFlags: 1, gridCols: 8, dirtyTileBitmap: new Uint8Array([1, 0]), isKeyframe: false };
    const mergedResize = mergeHybridVideoMasks([m1, resized]);
    assert.ok(mergedResize !== null);
    assert.equal(mergedResize.isKeyframe, true);
  });

  void it("fnv1a64Slot10 matches Rust vectors, decodes 0x7800 HistoryCacheRef + 0x8000 DedupRun, and gates MoveRectOp", () => {
    // Bit-exact parity with Rust `tile_payload_history_slot`.
    assert.equal(fnv1a64Slot10(new Uint8Array([])), 805);
    assert.equal(fnv1a64Slot10(new TextEncoder().encode("kuku-tile-v1")), 266);
    const solidTile = new Uint8Array([0x01, 0x1e, 0x1e, 0x1e]);
    const solidSlot = fnv1a64Slot10(solidTile);
    assert.equal(solidSlot, 146);

    const cache = new KukuTileHistoryCache();

    // Batch 1: literal `solidTile` with HISTORY_CACHE flag populates cache slot 146.
    const body1 = new Uint8Array([
      0, 0, // move_count = 0
      1, 0, // op_count = 1
      0, 0, 4, 0, // (0, 0), len = 4
      ...solidTile,
    ]);
    const pkt1 = new Uint8Array(8 + 16 + body1.length);
    const dv1 = new DataView(pkt1.buffer);
    dv1.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
    dv1.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V2, true);
    dv1.setUint16(8, 0, true);
    dv1.setUint32(10, 5, true);
    dv1.setUint16(14, 1280, true);
    dv1.setUint16(16, 720, true);
    pkt1[18] = TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE;
    dv1.setUint32(20, body1.length, true);
    pkt1.set(body1, 24);

    // Without cache, flag 0x02 must fail cleanly.
    assert.equal(parseLiveTilePatchPacket(pkt1.buffer), null);

    const parsed1 = parseLiveTilePatchPacket(pkt1.buffer, cache);
    assert.ok(parsed1 !== null);
    assert.equal(parsed1.patches.length, 1);
    assert.deepEqual(parsed1.patches[0].payload, solidTile);
    assert.deepEqual(cache.get(solidSlot), solidTile);

    // Batch 2: op 0 is 0x7800 | solidSlot (HistoryCacheRef), op 1 is 0x8000 | ((2 - 1) << 10) | 0 (DedupRun x2).
    const histTag = 0x7800 | solidSlot;
    const runTag = 0x8000 | (1 << 10) | 0;
    const body2 = new Uint8Array([
      0, 0, // move_count = 0
      2, 0, // op_count = 2
      2, 3, histTag & 0xff, histTag >>> 8,
      3, 3, runTag & 0xff, runTag >>> 8,
    ]);
    const pkt2 = new Uint8Array(8 + 16 + body2.length);
    const dv2 = new DataView(pkt2.buffer);
    dv2.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
    dv2.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V2, true);
    dv2.setUint16(8, 0, true);
    dv2.setUint32(10, 6, true);
    dv2.setUint16(14, 1280, true);
    dv2.setUint16(16, 720, true);
    pkt2[18] = TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE;
    dv2.setUint32(20, body2.length, true);
    pkt2.set(body2, 24);

    const parsed2 = parseLiveTilePatchPacket(pkt2.buffer, cache);
    assert.ok(parsed2 !== null);
    assert.equal(parsed2.patches.length, 3);
    assert.deepEqual(parsed2.patches[0], { gridX: 2, gridY: 3, payload: solidTile });
    assert.deepEqual(parsed2.patches[1], { gridX: 3, gridY: 3, payload: solidTile });
    assert.deepEqual(parsed2.patches[2], { gridX: 4, gridY: 3, payload: solidTile });

    // Watermark gating on MoveRectOp: stale move rejected, newer move accepted and advances watermark.
    const wm = new HybridTileWatermarkTracker();
    wm.onVideoFrame(1280, 720, 10, true, undefined, null);
    assert.equal(wm.shouldApplyMoveRect(1280, 720, 64, 64, 256, 192, 9), false);
    assert.equal(wm.shouldApplyMoveRect(1280, 720, 64, 64, 256, 192, 11), true);
    assert.equal(wm.shouldApplyMoveRect(1280, 720, 64, 64, 256, 192, 10), false);
    assert.equal(wm.shouldApplyMoveRect(1280, 720, 64, 64, 256, 192, 11), false);
    assert.equal(wm.shouldApplyMoveRect(1280, 720, 448, 64, 128, 128, 11), true);
  });

  void it("matches reference 64-bit FNV-1a slot10 bit-for-bit across edge and random buffers", () => {
    const refFnv1a64Slot10 = (bytes: Uint8Array): number => {
      let h = 0xcbf29ce484222325n;
      const prime = 0x00000100000001b3n;
      const mask = 0xffffffffffffffffn;
      for (let i = 0; i < bytes.byteLength; i++) {
        h ^= BigInt(bytes[i]);
        h = (h * prime) & mask;
      }
      return Number(h & 1023n);
    };

    assert.equal(fnv1a64Slot10(new Uint8Array(0)), refFnv1a64Slot10(new Uint8Array(0)));
    assert.equal(fnv1a64Slot10(new Uint8Array([0])), refFnv1a64Slot10(new Uint8Array([0])));
    assert.equal(fnv1a64Slot10(new Uint8Array([0xff])), refFnv1a64Slot10(new Uint8Array([0xff])));
    let seed = 0x13579bdf;
    for (let len = 1; len <= 300; len += 17) {
      const buf = new Uint8Array(len);
      for (let i = 0; i < len; i++) {
        seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
        buf[i] = seed >>> 24;
      }
      assert.equal(fnv1a64Slot10(buf), refFnv1a64Slot10(buf));
    }
  });

  void it("shouldApplyMoveRect clears sharpMask and decrements sharpCount without underflow", () => {
    const wm = new HybridTileWatermarkTracker();
    // 256x128 => 4x2 = 8 tiles
    wm.onVideoFrame(256, 128, 10, true);
    assert.equal(wm.getSharpCoveragePct(), 0);

    // Mark 3 tiles as sharp at seq=11: (0,0), (1,0), (3,1)
    assert.equal(wm.shouldApplyTile(256, 128, 0, 0, 11), true);
    assert.equal(wm.shouldApplyTile(256, 128, 1, 0, 11), true);
    assert.equal(wm.shouldApplyTile(256, 128, 3, 1, 11), true);
    assert.equal(wm.getSharpCoveragePct(), 37.5); // 3/8

    // MoveRect covering (0,0), (1,0), (2,0) at seq=12 clears 2 sharp tiles, leaving (3,1)
    assert.equal(wm.shouldApplyMoveRect(256, 128, 0, 0, 192, 64, 12), true);
    assert.equal(wm.getSharpCoveragePct(), 12.5); // 1/8

    // Applying a move over already-non-sharp tiles (0,0) at seq=13 does not underflow
    assert.equal(wm.shouldApplyMoveRect(256, 128, 0, 0, 64, 64, 13), true);
    assert.equal(wm.getSharpCoveragePct(), 12.5); // still 1/8

    // Equal-seq video frame at seq=13 must NOT keep (0,0) protected because sharpMask was cleared
    const mask = new Uint8Array([0b0000_0001]); // bit 0 => (0,0) only; (3,1) stays sharp
    const filtered = wm.applyAndFilterVideoMask(256, 128, 13, false, 4, mask);
    assert.ok(filtered !== null);
    assert.equal(filtered[0] & 0b0000_0001, 0b0000_0001);
    assert.equal(wm.getSharpCoveragePct(), 12.5); // (3,1) still sharp

    // MoveRect covering (3,1) at seq=14 clears the final sharp tile -> 0%
    assert.equal(wm.shouldApplyMoveRect(256, 128, 192, 64, 64, 64, 14), true);
    assert.equal(wm.getSharpCoveragePct(), 0);
  });

  void it("accepts V1 moveCount up to 256 and rejects 257 with move_count reason", () => {
    const buildV1WithMoves = (moveCount: number): ArrayBuffer => {
      const buf = new ArrayBuffer(8 + 14 + moveCount * 12);
      const dv = new DataView(buf);
      dv.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
      dv.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V1, true);
      dv.setUint16(6, 0, true);
      dv.setUint16(8, 0, true); // sourceId
      dv.setUint32(10, 7, true); // refFrameSeq
      dv.setUint16(14, 1920, true);
      dv.setUint16(16, 1080, true);
      dv.setUint16(18, moveCount, true);
      for (let i = 0; i < moveCount; i++) {
        const off = 20 + i * 12;
        dv.setUint16(off, 0, true);
        dv.setUint16(off + 2, 0, true);
        dv.setUint16(off + 4, 64, true);
        dv.setUint16(off + 6, 64, true);
        dv.setUint16(off + 8, 64, true);
        dv.setUint16(off + 10, 0, true);
      }
      dv.setUint16(20 + moveCount * 12, 0, true); // patchCount
      return buf;
    };

    const ok256 = parseLiveTilePatchPacket(buildV1WithMoves(256));
    assert.ok(ok256 !== null);
    assert.equal(ok256.moveRects.length, 256);
    assert.equal(getLastTileBatchParseErrorReason(), null);

    const bad257 = parseLiveTilePatchPacket(buildV1WithMoves(257));
    assert.equal(bad257, null);
    assert.equal(getLastTileBatchParseErrorReason(), "move_count");

    // Subsequent valid packet resets the last error reason back to null.
    assert.ok(parseLiveTilePatchPacket(buildV1WithMoves(1)) !== null);
    assert.equal(getLastTileBatchParseErrorReason(), null);
  });

  void it("reports distinct error reasons for history_cache_miss, trailing_bytes, move_count, and lz4_error", () => {
    const wrapV2 = (flags: number, uncompLen: number, body: Uint8Array): ArrayBuffer => {
      const buf = new ArrayBuffer(8 + 16 + body.byteLength);
      const dv = new DataView(buf);
      dv.setUint32(0, LIVE_TILE_PATCH_MAGIC, true);
      dv.setUint16(4, EXT_ID_GFX_TILE_PATCH_BATCH_V2, true);
      dv.setUint16(6, 0, true);
      dv.setUint16(8, 0, true); // sourceId
      dv.setUint32(10, 12, true); // refFrameSeq
      dv.setUint16(14, 1280, true);
      dv.setUint16(16, 720, true);
      dv.setUint8(18, flags);
      dv.setUint8(19, 0);
      dv.setUint32(20, uncompLen, true);
      new Uint8Array(buf, 24).set(body);
      return buf;
    };

    // history_cache_miss: valid header + empty cache + ref to slot 5 (0x7805)
    const histBody = new Uint8Array(8);
    const hdv = new DataView(histBody.buffer);
    hdv.setUint16(0, 0, true); // moveCount
    hdv.setUint16(2, 1, true); // opCount
    histBody[4] = 0; // gx
    histBody[5] = 0; // gy
    hdv.setUint16(6, 0x7805, true);
    const cache = new KukuTileHistoryCache();
    assert.equal(
      parseLiveTilePatchPacket(wrapV2(TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE, histBody.byteLength, histBody), cache),
      null
    );
    assert.equal(getLastTileBatchParseErrorReason(), "history_cache_miss");

    // trailing_bytes: 1 extra byte after empty batch body
    const trailingBody = new Uint8Array([0, 0, 0, 0, 0xff]);
    assert.equal(parseLiveTilePatchPacket(wrapV2(0, trailingBody.byteLength, trailingBody)), null);
    assert.equal(getLastTileBatchParseErrorReason(), "trailing_bytes");

    // trailing_bytes at outer uncompressed payload boundary
    assert.equal(parseLiveTilePatchPacket(wrapV2(0, 4, trailingBody)), null);
    assert.equal(getLastTileBatchParseErrorReason(), "trailing_bytes");

    // move_count: V2 moveCount === 257
    const badMoveBody = new Uint8Array(4);
    new DataView(badMoveBody.buffer).setUint16(0, 257, true);
    assert.equal(parseLiveTilePatchPacket(wrapV2(0, badMoveBody.byteLength, badMoveBody)), null);
    assert.equal(getLastTileBatchParseErrorReason(), "move_count");

    // lz4_error: truncated/corrupt LZ4 payload
    const badLz4Body = new Uint8Array([0xff, 0x00]);
    assert.equal(parseLiveTilePatchPacket(wrapV2(TILE_PATCH_BATCH_V2_FLAG_LZ4, 16, badLz4Body)), null);
    assert.equal(getLastTileBatchParseErrorReason(), "lz4_error");
  });
});
