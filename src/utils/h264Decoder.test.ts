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
  HardwareH264StreamDecoder,
  LIVE_H264_FLAG_HYBRID_MASK,
  LIVE_H264_PACKET_MAGIC,
  buildAvcCDecoderConfig,
  buildHvcCDecoderConfig,
  minHevcLevelIdcForResolution,
  nextKeyframeRequestBackoffMs,
  resolveAvcCodecLevelIdc,
  parseAv1SequenceHeaderCodec,
  pickAv1CodecForSize,
  pickVp9CodecForSize,
  resolveDecoderHardwareAcceleration,
  resolveMaxPendingJsChunks,
  rewriteH264SpsForZeroLatency,
  rewriteHevcSpsForHybridColor,
} from "./h264Decoder.ts";

class BitWriter {
  private readonly bits: number[] = [];
  writeBit(b: number): void {
    this.bits.push(b & 1);
  }
  writeBits(val: number, count: number): void {
    for (let i = count - 1; i >= 0; i--) {
      this.bits.push((val >>> i) & 1);
    }
  }
  writeUe(val: number): void {
    const code = val + 1;
    const len = 32 - Math.clz32(code);
    for (let i = 0; i < len - 1; i++) this.bits.push(0);
    this.writeBits(code, len);
  }
  toRbsp(): Uint8Array {
    this.bits.push(1);
    while (this.bits.length % 8 !== 0) this.bits.push(0);
    const out = new Uint8Array(this.bits.length / 8);
    for (let i = 0; i < this.bits.length; i++) {
      out[i >> 3] |= this.bits[i] << (7 - (i & 7));
    }
    return out;
  }
}

class BitReader {
  private pos = 0;
  private readonly data: Uint8Array;
  constructor(data: Uint8Array) {
    this.data = data;
  }
  readBit(): number {
    const b = (this.data[this.pos >> 3] >>> (7 - (this.pos & 7))) & 1;
    this.pos++;
    return b;
  }
  readBits(n: number): number {
    let v = 0;
    for (let i = 0; i < n; i++) v = (v << 1) | this.readBit();
    return v >>> 0;
  }
  readUe(): number {
    let zeros = 0;
    while (this.readBit() === 0) zeros++;
    if (zeros === 0) return 0;
    return ((1 << zeros) | this.readBits(zeros)) - 1;
  }
}

function addEpbAndHeader(nalHeader: number, rbsp: Uint8Array): Uint8Array {
  const out: number[] = [nalHeader];
  let zeros = 0;
  for (let i = 0; i < rbsp.length; i++) {
    const b = rbsp[i];
    if (zeros >= 2 && b <= 3) {
      out.push(0x03);
      zeros = 0;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return new Uint8Array(out);
}

function stripEpb(nal: Uint8Array): Uint8Array {
  const out: number[] = [];
  let zeros = 0;
  for (let i = 1; i < nal.length; i++) {
    const b = nal[i];
    if (zeros >= 2 && b === 3) {
      zeros = 0;
      continue;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return new Uint8Array(out);
}

function buildTestSps(opts: {
  profileIdc: number;
  levelIdc?: number;
  widthMbsMinus1?: number;
  heightMapUnitsMinus1?: number;
  cropRight?: number;
  vuiPresent: 0 | 1;
  videoSignalPresent?: 0 | 1;
  colourDescPresent?: 0 | 1;
  fullRange?: 0 | 1;
  primaries?: number;
  transfer?: number;
  matrix?: number;
  maxNumReorderFrames?: number;
}): Uint8Array {
  const w = new BitWriter();
  w.writeBits(opts.profileIdc, 8);
  w.writeBits(0, 8); // constraint flags
  w.writeBits(opts.levelIdc ?? 31, 8); // default level 3.1
  w.writeUe(0); // sps_id
  if (opts.profileIdc === 100) {
    w.writeUe(1); // chroma_format_idc = 4:2:0
    w.writeUe(0); // bit_depth_luma_minus8
    w.writeUe(0); // bit_depth_chroma_minus8
    w.writeBit(0); // qpprime_y_zero_transform_bypass_flag
    w.writeBit(0); // seq_scaling_matrix_present_flag
  }
  w.writeUe(0); // log2_max_frame_num_minus4
  w.writeUe(0); // pic_order_cnt_type
  w.writeUe(0); // log2_max_pic_order_cnt_lsb_minus4
  w.writeUe(2); // max_num_ref_frames
  w.writeBit(0); // gaps_in_frame_num_value_allowed_flag
  w.writeUe(opts.widthMbsMinus1 ?? 119); // default 1920px
  w.writeUe(opts.heightMapUnitsMinus1 ?? 67); // default 1088px
  w.writeBit(1); // frame_mbs_only_flag
  w.writeBit(1); // direct_8x8_inference_flag
  if (opts.cropRight && opts.cropRight > 0) {
    w.writeBit(1); // frame_cropping_flag
    w.writeUe(0);
    w.writeUe(opts.cropRight);
    w.writeUe(0);
    w.writeUe(0);
  } else {
    w.writeBit(0); // frame_cropping_flag
  }
  w.writeBit(opts.vuiPresent);
  if (opts.vuiPresent === 1) {
    w.writeBit(0); // aspect_ratio_info_present_flag
    w.writeBit(0); // overscan_info_present_flag
    const vst = opts.videoSignalPresent ?? 0;
    w.writeBit(vst);
    if (vst === 1) {
      w.writeBits(5, 3); // video_format = unspecified
      w.writeBit(opts.fullRange ?? 0); // video_full_range_flag
      const cdp = opts.colourDescPresent ?? 0;
      w.writeBit(cdp);
      if (cdp === 1) {
        w.writeBits(opts.primaries ?? 1, 8);
        w.writeBits(opts.transfer ?? 1, 8);
        w.writeBits(opts.matrix ?? 1, 8);
      }
    }
    w.writeBit(0); // chroma_loc_info_present_flag
    w.writeBit(0); // timing_info_present_flag
    w.writeBit(0); // nal_hrd_parameters_present_flag
    w.writeBit(0); // vcl_hrd_parameters_present_flag
    w.writeBit(0); // pic_struct_present_flag
    if (opts.maxNumReorderFrames !== undefined) {
      w.writeBit(1); // bitstream_restriction_flag
      w.writeBit(1); // motion_vectors_over_pic_boundaries_flag
      w.writeUe(0);
      w.writeUe(0);
      w.writeUe(13);
      w.writeUe(11);
      w.writeUe(opts.maxNumReorderFrames);
      w.writeUe(2);
    } else {
      w.writeBit(0); // bitstream_restriction_flag
    }
  }
  return addEpbAndHeader(0x67, w.toRbsp());
}

function buildTestHevcSps(opts: {
  vuiPresent: 0 | 1;
  videoSignalPresent?: 0 | 1;
  colourDescPresent?: 0 | 1;
  fullRange?: 0 | 1;
  primaries?: number;
  transfer?: number;
  matrix?: number;
  includeShortTermRps?: boolean;
  levelIdc?: number;
}): Uint8Array {
  const w = new BitWriter();
  w.writeBits(0, 4); // sps_video_parameter_set_id
  w.writeBits(0, 3); // sps_max_sub_layers_minus1
  w.writeBit(1); // sps_temporal_id_nesting_flag
  // profile_tier_level(1, 0): 96 bits (1B profile + 4B compat + 6B constraint + 1B level)
  w.writeBits(1, 8); // general_profile_idc = Main
  w.writeBits(0x60, 8); // compat[0]
  w.writeBits(0, 8); // compat[1]
  w.writeBits(0, 16); // compat[2..3]
  w.writeBits(0xb0, 8); // constraint[0]
  w.writeBits(0, 16); // constraint[1..2]
  w.writeBits(0, 16); // constraint[3..4]
  w.writeBits(0, 8); // constraint[5]
  w.writeBits(opts.levelIdc ?? 120, 8); // general_level_idc (default L4.0)
  w.writeUe(0); // sps_seq_parameter_set_id
  w.writeUe(1); // chroma_format_idc = 4:2:0
  w.writeUe(1920); // pic_width_in_luma_samples
  w.writeUe(1088); // pic_height_in_luma_samples
  w.writeBit(0); // conformance_window_flag
  w.writeUe(0); // bit_depth_luma_minus8
  w.writeUe(0); // bit_depth_chroma_minus8
  w.writeUe(4); // log2_max_pic_order_cnt_lsb_minus4
  w.writeBit(1); // sps_sub_layer_ordering_info_present_flag
  w.writeUe(1); // max_dec_pic_buffering_minus1
  w.writeUe(0); // max_num_reorder_pics
  w.writeUe(0); // max_latency_increase_plus1
  w.writeUe(0); // log2_min_luma_coding_block_size_minus3
  w.writeUe(3); // log2_diff_max_min_luma_coding_block_size
  w.writeUe(0); // log2_min_luma_transform_block_size_minus2
  w.writeUe(3); // log2_diff_max_min_luma_transform_block_size
  w.writeUe(0); // max_transform_hierarchy_depth_inter
  w.writeUe(0); // max_transform_hierarchy_depth_intra
  w.writeBit(0); // scaling_list_enabled_flag
  w.writeBit(1); // amp_enabled_flag
  w.writeBit(1); // sample_adaptive_offset_enabled_flag
  w.writeBit(0); // pcm_enabled_flag
  if (opts.includeShortTermRps) {
    w.writeUe(2); // num_short_term_ref_pic_sets
    // idx=0: 1 negative ref
    w.writeUe(1); // num_negative_pics
    w.writeUe(0); // num_positive_pics
    w.writeUe(0); // delta_poc_s0_minus1
    w.writeBit(1); // used_by_curr_pic_s0_flag
    // idx=1: inter_ref_pic_set_prediction_flag = 1
    w.writeBit(1);
    w.writeBit(0); // delta_rps_sign
    w.writeUe(0); // abs_delta_rps_minus1
    w.writeBit(1); // used_by_curr_pic_flag[0]
    w.writeBit(0); // used_by_curr_pic_flag[1]
    w.writeBit(1); // use_delta_flag[1]
  } else {
    w.writeUe(0); // num_short_term_ref_pic_sets
  }
  w.writeBit(0); // long_term_ref_pics_present_flag
  w.writeBit(1); // sps_temporal_mvp_enabled_flag
  w.writeBit(1); // strong_intra_smoothing_enabled_flag
  w.writeBit(opts.vuiPresent);
  if (opts.vuiPresent === 1) {
    w.writeBit(0); // aspect_ratio_info_present_flag
    w.writeBit(0); // overscan_info_present_flag
    const vst = opts.videoSignalPresent ?? 0;
    w.writeBit(vst);
    if (vst === 1) {
      w.writeBits(5, 3);
      w.writeBit(opts.fullRange ?? 0);
      const cdp = opts.colourDescPresent ?? 0;
      w.writeBit(cdp);
      if (cdp === 1) {
        w.writeBits(opts.primaries ?? 1, 8);
        w.writeBits(opts.transfer ?? 1, 8);
        w.writeBits(opts.matrix ?? 1, 8);
      }
    }
    w.writeBit(0); // chroma_loc_info_present_flag
    w.writeBit(0); // neutral_chroma_indication_flag
    w.writeBit(0); // field_seq_flag
    w.writeBit(0); // frame_field_info_present_flag
    w.writeBit(0); // default_display_window_flag
    w.writeBit(0); // vui_timing_info_present_flag
    w.writeBit(0); // bitstream_restriction_flag
  }
  const rbsp = w.toRbsp();
  // Prefix 2-byte HEVC SPS NAL header (type 33 -> (33 << 1) = 0x42, layer=0, tid=1 -> 0x01)
  const out: number[] = [0x42, 0x01];
  let zeros = 0;
  for (let i = 0; i < rbsp.byteLength; i++) {
    const b = rbsp[i];
    if (zeros >= 2 && b <= 0x03) {
      out.push(0x03);
      zeros = 0;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return new Uint8Array(out);
}

function parseHevcVuiColor(sps: Uint8Array): ParsedVuiColor {
  const rbsp = new Uint8Array(sps.byteLength - 2);
  let rbspLen = 0;
  let zeros = 0;
  for (let i = 2; i < sps.byteLength; i++) {
    const b = sps[i];
    if (zeros >= 2 && b === 0x03) {
      zeros = 0;
      continue;
    }
    rbsp[rbspLen++] = b;
    zeros = b === 0 ? zeros + 1 : 0;
  }
  const r = new BitReader(rbsp.subarray(0, rbspLen));
  r.readBits(4);
  const maxSub = r.readBits(3);
  r.readBit();
  for (let i = 0; i < 6; i++) r.readBits(16); // profile_tier_level(1, 0)
  for (let i = 0; i < maxSub; i++) { r.readBit(); r.readBit(); }
  if (maxSub > 0) for (let i = maxSub; i < 8; i++) r.readBits(2);
  r.readUe(); // sps_id
  const chroma = r.readUe();
  if (chroma === 3) r.readBit();
  r.readUe();
  r.readUe();
  if (r.readBit() === 1) { r.readUe(); r.readUe(); r.readUe(); r.readUe(); }
  r.readUe();
  r.readUe();
  const log2Poc = r.readUe();
  const ord = r.readBit();
  for (let i = ord === 1 ? 0 : maxSub; i <= maxSub; i++) { r.readUe(); r.readUe(); r.readUe(); }
  for (let i = 0; i < 6; i++) r.readUe();
  if (r.readBit() === 1 && r.readBit() === 1) throw new Error("unexpected scaling list");
  r.readBit();
  r.readBit();
  if (r.readBit() === 1) { r.readBits(4); r.readBits(4); r.readUe(); r.readUe(); r.readBit(); }
  const numSt = r.readUe();
  const counts: number[] = [];
  for (let idx = 0; idx < numSt; idx++) {
    const inter = idx !== 0 ? r.readBit() : 0;
    if (inter === 1) {
      r.readBit();
      r.readUe();
      let next = 0;
      for (let j = 0; j <= counts[idx - 1]; j++) {
        const used = r.readBit();
        const useDelta = used === 1 ? 1 : r.readBit();
        if (useDelta === 1) next++;
      }
      counts.push(next);
    } else {
      const neg = r.readUe();
      const pos = r.readUe();
      counts.push(neg + pos);
      for (let j = 0; j < neg + pos; j++) { r.readUe(); r.readBit(); }
    }
  }
  if (r.readBit() === 1) {
    const nLt = r.readUe();
    for (let i = 0; i < nLt; i++) { r.readBits(log2Poc + 4); r.readBit(); }
  }
  r.readBit();
  r.readBit();
  const vuiPresent = r.readBit();
  if (!vuiPresent) {
    return {
      vuiPresent: 0,
      videoSignalPresent: 0,
      videoFullRange: 0,
      colourDescPresent: 0,
      colourPrimaries: 0,
      transferCharacteristics: 0,
      matrixCoefficients: 0,
      bitstreamRestriction: 0,
      maxNumReorderFrames: -1,
    };
  }
  if (r.readBit() === 1) {
    const ar = r.readBits(8);
    if (ar === 255) { r.readBits(16); r.readBits(16); }
  }
  if (r.readBit() === 1) r.readBit();
  const videoSignalPresent = r.readBit();
  let videoFullRange = 0;
  let colourDescPresent = 0;
  let colourPrimaries = 0;
  let transferCharacteristics = 0;
  let matrixCoefficients = 0;
  if (videoSignalPresent === 1) {
    r.readBits(3);
    videoFullRange = r.readBit();
    colourDescPresent = r.readBit();
    if (colourDescPresent === 1) {
      colourPrimaries = r.readBits(8);
      transferCharacteristics = r.readBits(8);
      matrixCoefficients = r.readBits(8);
    }
  }
  return {
    vuiPresent,
    videoSignalPresent,
    videoFullRange,
    colourDescPresent,
    colourPrimaries,
    transferCharacteristics,
    matrixCoefficients,
    bitstreamRestriction: 0,
    maxNumReorderFrames: -1,
  };
}

interface ParsedVuiColor {
  vuiPresent: number;
  videoSignalPresent: number;
  videoFullRange: number;
  colourDescPresent: number;
  colourPrimaries: number;
  transferCharacteristics: number;
  matrixCoefficients: number;
  bitstreamRestriction: number;
  maxNumReorderFrames: number;
}

function parseVuiColor(sps: Uint8Array): ParsedVuiColor {
  const r = new BitReader(stripEpb(sps));
  const profileIdc = r.readBits(8);
  r.readBits(8);
  r.readBits(8);
  r.readUe();
  if (profileIdc === 100) {
    r.readUe();
    r.readUe();
    r.readUe();
    r.readBit();
    r.readBit();
  }
  r.readUe();
  r.readUe();
  r.readUe();
  r.readUe();
  r.readBit();
  r.readUe();
  r.readUe();
  const frameMbsOnly = r.readBit();
  if (frameMbsOnly === 0) r.readBit();
  r.readBit();
  if (r.readBit() === 1) {
    r.readUe();
    r.readUe();
    r.readUe();
    r.readUe();
  }

  const vuiPresent = r.readBit();
  if (!vuiPresent) {
    return {
      vuiPresent: 0,
      videoSignalPresent: 0,
      videoFullRange: 0,
      colourDescPresent: 0,
      colourPrimaries: 0,
      transferCharacteristics: 0,
      matrixCoefficients: 0,
      bitstreamRestriction: 0,
      maxNumReorderFrames: -1,
    };
  }
  r.readBit(); // aspect_ratio
  r.readBit(); // overscan
  const videoSignalPresent = r.readBit();
  let videoFullRange = 0;
  let colourDescPresent = 0;
  let colourPrimaries = 0;
  let transferCharacteristics = 0;
  let matrixCoefficients = 0;
  if (videoSignalPresent) {
    r.readBits(3);
    videoFullRange = r.readBit();
    colourDescPresent = r.readBit();
    if (colourDescPresent) {
      colourPrimaries = r.readBits(8);
      transferCharacteristics = r.readBits(8);
      matrixCoefficients = r.readBits(8);
    }
  }
  r.readBit(); // chroma_loc
  const timingPresent = r.readBit();
  if (timingPresent) {
    r.readBits(32);
    r.readBits(32);
    r.readBit();
  }
  r.readBit(); // nal_hrd
  r.readBit(); // vcl_hrd
  r.readBit(); // pic_struct
  const bitstreamRestriction = r.readBit();
  let maxNumReorderFrames = -1;
  if (bitstreamRestriction) {
    r.readBit(); // motion_vectors_over_pic_boundaries
    r.readUe();
    r.readUe();
    r.readUe();
    r.readUe();
    maxNumReorderFrames = r.readUe();
  }
  return {
    vuiPresent,
    videoSignalPresent,
    videoFullRange,
    colourDescPresent,
    colourPrimaries,
    transferCharacteristics,
    matrixCoefficients,
    bitstreamRestriction,
    maxNumReorderFrames,
  };
}

void describe("rewriteH264SpsForZeroLatency Annex E.1.1 color matrix", () => {
  void it("injects BT.709 Limited with sRGB transfer (13) and zero-reorder on Baseline SPS with vuiPresent=0", () => {
    const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, 0);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.vuiPresent, 1);
    assert.equal(parsed.videoSignalPresent, 1);
    assert.equal(parsed.videoFullRange, 0);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 1);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 1);
    assert.equal(parsed.bitstreamRestriction, 1);
    assert.equal(parsed.maxNumReorderFrames, 0);

    // Idempotent on second pass
    const twice = rewriteH264SpsForZeroLatency(rewritten, true, 0);
    const parsedTwice = parseVuiColor(twice);
    assert.equal(parsedTwice.colourPrimaries, 1);
    assert.equal(parsedTwice.transferCharacteristics, 13);
    assert.equal(parsedTwice.maxNumReorderFrames, 0);
  });

  void it("overrides existing hardware encoder BT.709 transfer (1) to sRGB (13) even when maxNumReorderFrames=0", () => {
    const sps = buildTestSps({
      profileIdc: 100,
      vuiPresent: 1,
      videoSignalPresent: 1,
      colourDescPresent: 1,
      fullRange: 0,
      primaries: 1,
      transfer: 1,
      matrix: 1,
      maxNumReorderFrames: 0,
    });
    const rewritten = rewriteH264SpsForZeroLatency(sps, false, 0);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 1);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 1);
    assert.equal(parsed.videoFullRange, 0);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("injects BT.709 Full with sRGB transfer (13) on High Profile SPS with vuiPresent=1 and no video_signal_type", () => {
    const sps = buildTestSps({ profileIdc: 100, vuiPresent: 1, videoSignalPresent: 0 });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, 1);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.videoSignalPresent, 1);
    assert.equal(parsed.videoFullRange, 1);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 1);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 1);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("injects BT.601 Limited with sRGB transfer (13) on High Profile SPS with video_signal_type=1 and no colour_description", () => {
    const sps = buildTestSps({
      profileIdc: 100,
      vuiPresent: 1,
      videoSignalPresent: 1,
      colourDescPresent: 0,
    });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, 2);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.videoSignalPresent, 1);
    assert.equal(parsed.videoFullRange, 0);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 6);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 6);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("rewrites HEVC SPS VUI to sRGB transfer (13) only in HybridGfxV1 mode", () => {
    const rawNoVui = buildTestHevcSps({ vuiPresent: 0, includeShortTermRps: true });
    assert.equal(rewriteHevcSpsForHybridColor(rawNoVui, undefined), rawNoVui);

    const injected = rewriteHevcSpsForHybridColor(rawNoVui, 0);
    const pInjected = parseHevcVuiColor(injected);
    assert.equal(pInjected.vuiPresent, 1);
    assert.equal(pInjected.videoSignalPresent, 1);
    assert.equal(pInjected.videoFullRange, 0);
    assert.equal(pInjected.colourDescPresent, 1);
    assert.equal(pInjected.colourPrimaries, 1);
    assert.equal(pInjected.transferCharacteristics, 13);
    assert.equal(pInjected.matrixCoefficients, 1);

    const rawBt709 = buildTestHevcSps({
      vuiPresent: 1,
      videoSignalPresent: 1,
      colourDescPresent: 1,
      fullRange: 0,
      primaries: 1,
      transfer: 1,
      matrix: 1,
      includeShortTermRps: true,
    });
    const overridden = rewriteHevcSpsForHybridColor(rawBt709, 0);
    const pOver = parseHevcVuiColor(overridden);
    assert.equal(pOver.colourPrimaries, 1);
    assert.equal(pOver.transferCharacteristics, 13);
    assert.equal(pOver.matrixCoefficients, 1);
    assert.equal(pOver.videoFullRange, 0);
  });

  void it("feeds HEVC keyframe + P-frame with HybridVideoPrefix without mid-GOP reconfigure", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const configureDescs: Uint8Array[] = [];
    const fedChunks: Array<{ type: string }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { description?: Uint8Array }): void {
        this.state = "configured";
        if (cfg.description) configureDescs.push(new Uint8Array(cfg.description));
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        fedChunks.push({ type: chunk.type });
      }
      public close(): void {
        this.state = "closed";
      }
    }
    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    const extractHevcSpsFromHvcC = (hvcC: Uint8Array): Uint8Array => {
      const numArrays = hvcC[22];
      let p = 23;
      for (let i = 0; i < numArrays; i++) {
        const type = hvcC[p] & 0x3f;
        const numNalus = (hvcC[p + 1] << 8) | hvcC[p + 2];
        p += 3;
        for (let j = 0; j < numNalus; j++) {
          const nLen = (hvcC[p] << 8) | hvcC[p + 1];
          p += 2;
          if (type === 33) return hvcC.subarray(p, p + nLen);
          p += nLen;
        }
      }
      throw new Error("SPS not found in hvcC");
    };
    const makeHevcPkt = (
      seq: number,
      isKey: boolean,
      hybridColorFlags: number | null,
      nals: Uint8Array[]
    ): ArrayBuffer => {
      const prefix = hybridColorFlags === null ? [] : [1, 0, hybridColorFlags & 0xff, 1, 0x01];
      let bodyLen = prefix.length;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const buf = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(buf);
      const bytes = new Uint8Array(buf);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 128, true);
      dv.setUint32(8, 64, true);
      dv.setUint32(12, seq, true);
      dv.setUint32(
        16,
        (isKey ? 1 : 0) | 2 | (hybridColorFlags === null ? 0 : LIVE_H264_FLAG_HYBRID_MASK),
        true
      );
      let off = 20;
      if (prefix.length > 0) {
        bytes.set(prefix, off);
        off += prefix.length;
      }
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }
      return buf;
    };

    try {
      const vps = new Uint8Array([0x40, 0x01, 0x0c, 0x01, 0xff]);
      const sps = buildTestHevcSps({
        vuiPresent: 1,
        videoSignalPresent: 1,
        colourDescPresent: 1,
        fullRange: 0,
        primaries: 1,
        transfer: 1,
        matrix: 1,
      });
      const pps = new Uint8Array([0x44, 0x01, 0xc1, 0x72]);
      const idr = new Uint8Array([0x26, 0x01, 0xaf, 0x01]);
      const trail = new Uint8Array([0x02, 0x01, 0x55, 0x01]);

      const dec = new HardwareH264StreamDecoder("avc1.42e01e", () => {}, () => {}, () => {}, "prefer-hardware", "hvc1.1.6.L120.B0");
      assert.equal(dec.decodePacket(makeHevcPkt(1, true, 0, [vps, sps, pps, idr])), true);
      assert.equal(configureDescs.length, 1);
      const spsColor = parseHevcVuiColor(extractHevcSpsFromHvcC(configureDescs[0]));
      assert.equal(spsColor.transferCharacteristics, 13);
      assert.equal(spsColor.colourPrimaries, 1);
      assert.equal(spsColor.matrixCoefficients, 1);

      // Mid-GOP P-frame with classic (null) prefix must NOT trigger reconfigure
      assert.equal(dec.decodePacket(makeHevcPkt(2, false, null, [trail])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 2);
      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  void it("leaves colour description absent in ClassicVideo mode (colorFlags=undefined)", () => {
    const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, undefined);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.vuiPresent, 1);
    assert.equal(parsed.colourDescPresent, 0);
    assert.equal(parsed.bitstreamRestriction, 1);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("does not reconfigure VideoDecoder mid-GOP on hybrid/classic P-frames", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;

    const configureDescs: Uint8Array[] = [];
    const fedChunks: Array<{ type: string; data: Uint8Array }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }

    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { description?: Uint8Array }): void {
        this.state = "configured";
        if (cfg.description) {
          configureDescs.push(new Uint8Array(cfg.description));
        }
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        fedChunks.push({ type: chunk.type, data: chunk.data });
      }
      public close(): void {
        this.state = "closed";
      }
    }

    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    const extractSpsFromAvcC = (avcC: Uint8Array): Uint8Array => {
      const spsLen = (avcC[6] << 8) | avcC[7];
      return avcC.subarray(8, 8 + spsLen);
    };
    const makePkt = (seq: number, isKey: boolean, hybridColorFlags: number | null, nals: Uint8Array[]): ArrayBuffer => {
      const prefix =
        hybridColorFlags === null
          ? []
          : [1, 0, hybridColorFlags & 0xff, 1, 0x01];
      let bodyLen = prefix.length;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const buf = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(buf);
      const bytes = new Uint8Array(buf);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 128, true);
      dv.setUint32(8, 64, true);
      dv.setUint32(12, seq, true);
      dv.setUint32(16, (isKey ? 1 : 0) | (hybridColorFlags === null ? 0 : LIVE_H264_FLAG_HYBRID_MASK), true);
      let off = 20;
      if (prefix.length > 0) {
        bytes.set(prefix, off);
        off += prefix.length;
      }
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }
      return buf;
    };

    try {
      const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xce, 0x3c, 0x80]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const pSlice = new Uint8Array([0x41, 0x9a, 0x22, 0x11]);

      const dec = new HardwareH264StreamDecoder(
        "avc1.42e01e",
        () => {},
        () => {},
        () => {}
      );

      // 1. Masked Keyframe (seq=1) configures once with BT.709 VUI injected into avcC.
      assert.equal(dec.decodePacket(makePkt(1, true, 0, [sps, pps, idr])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 1);
      assert.equal(fedChunks[0].type, "key");
      const kfColor = parseVuiColor(extractSpsFromAvcC(configureDescs[0]));
      assert.equal(kfColor.colourDescPresent, 1);
      assert.equal(kfColor.colourPrimaries, 1);
      assert.equal(kfColor.transferCharacteristics, 13);
      const kfMask = dec.consumeHybridMaskForSeq(1);
      assert.ok(kfMask, "reconfigure must preserve the current keyframe's hybrid mask");
      assert.equal(kfMask.colorFlags, 0);

      // 2. Masked P-frame (seq=2) feeds cleanly with zero extra configure().
      assert.equal(dec.decodePacket(makePkt(2, false, 0, [pSlice])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 2);
      assert.equal(fedChunks[1].type, "delta");

      // 3. Unmasked P-frame (seq=3, mid-GOP disable) feeds cleanly with zero configure() reset.
      assert.equal(dec.decodePacket(makePkt(3, false, null, [pSlice])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 3);
      assert.equal(fedChunks[2].type, "delta");

      // 4. Unmasked Keyframe (seq=4) reconfigures cleanly back to classic VUI (colourDescPresent=0).
      assert.equal(dec.decodePacket(makePkt(4, true, null, [sps, pps, idr])), true);
      assert.equal(configureDescs.length, 2);
      assert.equal(fedChunks.length, 4);
      assert.equal(fedChunks[3].type, "key");
      const classicColor = parseVuiColor(extractSpsFromAvcC(configureDescs[1]));
      assert.equal(classicColor.colourDescPresent, 0);

      // 5. Masked Keyframe (seq=5) with HYBRID_COLOR_FLAG_BYPASS_BRIDGE (0x08) strips bit 0x08
      // from colorFlags so it still configures cleanly as BT.709 Limited (0) and never reconfigures on seq=8.
      assert.equal(dec.decodePacket(makePkt(5, true, 0x08 | 0, [sps, pps, idr])), true);
      assert.equal(configureDescs.length, 3);
      assert.equal(fedChunks.length, 5);
      const bridgeKfColor = parseVuiColor(extractSpsFromAvcC(configureDescs[2]));
      assert.equal(bridgeKfColor.colourDescPresent, 1);
      assert.equal(bridgeKfColor.colourPrimaries, 1);
      assert.equal(bridgeKfColor.videoFullRange, 0);
      const bridgeKfMask = dec.consumeHybridMaskForSeq(5);
      assert.ok(bridgeKfMask);
      assert.equal(bridgeKfMask.colorFlags, 0);

      // 6. Bridged P-frame jumping seq=5 -> seq=8 with bypass-bridge bit 0x08 feeds without gap rejection.
      assert.equal(dec.decodePacket(makePkt(8, false, 0x08 | 0, [pSlice])), true);
      assert.equal(configureDescs.length, 3);
      assert.equal(fedChunks.length, 6);
      assert.equal(fedChunks[5].type, "delta");

      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  void it("measures marginal per-frame service time when Android AMediaCodec pipelines with decodeQueueSize=0", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
      VideoFrame?: unknown;
      performance?: { now: () => number };
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const origVideoFrame = g.VideoFrame;
    const origPerfNow = performance.now;

    let fakeNowMs = 1000;
    const recordedDecodeMs: number[] = [];
    let outputCb: ((vf: { timestamp: number; displayWidth: number; displayHeight: number; codedWidth: number; codedHeight: number; close: () => void }) => void) | null = null;
    const inFlightTs: number[] = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }

    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      // Android AMediaCodec drains decodeQueueSize to 0 as soon as NDK input slots accept the chunk.
      public decodeQueueSize = 0;
      constructor(init: { output: typeof outputCb }) {
        outputCb = init.output;
      }
      public configure(): void {
        this.state = "configured";
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        inFlightTs.push(chunk.timestamp);
      }
      public close(): void {
        this.state = "closed";
      }
    }

    const emitFrame = (ts: number) => {
      outputCb?.({
        timestamp: ts,
        displayWidth: 2880,
        displayHeight: 1800,
        codedWidth: 2880,
        codedHeight: 1800,
        close: () => {},
      });
    };

    const makeH264Pkt = (seq: number, isKey: boolean, nals: Uint8Array[]): ArrayBuffer => {
      let bodyLen = 0;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const buf = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(buf);
      const bytes = new Uint8Array(buf);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 2880, true);
      dv.setUint32(8, 1800, true);
      dv.setUint32(12, seq, true);
      dv.setUint32(16, isKey ? 1 : 0, true);
      let off = 20;
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }
      return buf;
    };

    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;
    performance.now = () => fakeNowMs;

    try {
      const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xce, 0x3c, 0x80]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const pSlice = new Uint8Array([0x41, 0x9a, 0x22, 0x11]);

      const dec = new HardwareH264StreamDecoder(
        "avc1.42e01e",
        (_vf, _w, _h, _seq, decodeMs) => {
          recordedDecodeMs.push(decodeMs);
        },
        () => {},
        () => {}
      );

      // Simulate 3-frame hardware pipeline: fed every 16ms, each exits 55ms after feed (62.5 FPS throughput).
      for (let i = 0; i < 6; i++) {
        fakeNowMs = 1000 + i * 16;
        dec.decodePacket(makeH264Pkt(i + 1, i === 0, i === 0 ? [sps, pps, idr] : [pSlice]));
        if (i >= 3) {
          fakeNowMs = 1000 + (i - 3) * 16 + 55;
          emitFrame(inFlightTs.shift()!);
        }
      }
      while (inFlightTs.length > 0) {
        const idx = 6 - inFlightTs.length;
        fakeNowMs = 1000 + idx * 16 + 55;
        emitFrame(inFlightTs.shift()!);
      }

      assert.equal(recordedDecodeMs.length, 6);
      assert.ok(recordedDecodeMs[0] <= 32, `cold Frame 0 decodeMs should be clamped <= 32, got ${recordedDecodeMs[0]}`);
      for (let i = 1; i < recordedDecodeMs.length; i++) {
        assert.ok(
          recordedDecodeMs[i] < 20,
          `pipelined Frame ${i} marginal decodeMs should be < 20ms (not 55ms pipeline depth), got ${recordedDecodeMs[i]}`
        );
      }
      dec.dispose();
    } finally {
      performance.now = origPerfNow;
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
      g.VideoFrame = origVideoFrame;
    }
  });

  it("consumeAccumulatedHybridMaskUpToSeq sorts oldest-to-newest across normal and u32 wrap sequences", () => {
    const dec = new HardwareH264StreamDecoder(
      "avc1.42e01e",
      () => {},
      () => {},
      () => {}
    );
    const map = (
      dec as unknown as {
        pendingHybridMasksBySeq: Map<
          number,
          { colorFlags: number; gridCols: number; dirtyTileBitmap: Uint8Array; isKeyframe: boolean }
        >;
      }
    ).pendingHybridMasksBySeq;

    // Normal order inserted shuffled: keyframe at 98 followed by partial dirty masks at 99 & 100.
    // Because 98 is oldest, sorting oldest->newest selects seq=100 as `latest` (`colorFlags=3`)
    // and preserves `isKeyframe=true` (full-frame reset).
    map.set(100, {
      colorFlags: 3,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0100]),
      isKeyframe: false,
    });
    map.set(98, {
      colorFlags: 1,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0001]),
      isKeyframe: true,
    });
    map.set(99, {
      colorFlags: 2,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0010]),
      isKeyframe: false,
    });
    const mergedNormal = dec.consumeAccumulatedHybridMaskUpToSeq(100);
    assert.ok(mergedNormal);
    assert.equal(mergedNormal.isKeyframe, true);
    assert.equal(mergedNormal.colorFlags, 3);
    assert.equal(mergedNormal.dirtyTileBitmap[0], 0b0100);

    // Pure non-keyframe masks union all dirty bits while retaining newest `colorFlags`.
    map.set(100, {
      colorFlags: 7,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0100]),
      isKeyframe: false,
    });
    map.set(98, {
      colorFlags: 5,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0001]),
      isKeyframe: false,
    });
    map.set(99, {
      colorFlags: 6,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0010]),
      isKeyframe: false,
    });
    const mergedUnion = dec.consumeAccumulatedHybridMaskUpToSeq(100);
    assert.ok(mergedUnion);
    assert.equal(mergedUnion.isKeyframe, false);
    assert.equal(mergedUnion.colorFlags, 7);
    assert.equal(mergedUnion.dirtyTileBitmap[0], 0b0111);

    // Wrap-around u32 sequence: 0xffffffff (dirty) -> 0 (dirty) -> 1 (keyframe).
    map.set(1, {
      colorFlags: 9,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0100]),
      isKeyframe: true,
    });
    map.set(0xffffffff, {
      colorFlags: 7,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0001]),
      isKeyframe: false,
    });
    map.set(0, {
      colorFlags: 8,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0010]),
      isKeyframe: false,
    });
    const mergedWrap = dec.consumeAccumulatedHybridMaskUpToSeq(1);
    assert.ok(mergedWrap);
    assert.equal(mergedWrap.isKeyframe, true);
    assert.equal(mergedWrap.colorFlags, 9);
    assert.equal(mergedWrap.dirtyTileBitmap[0], 0b0100);

    dec.dispose();
  });

  it("picks resolution-appropriate AV1/VP9 levels and parses AV1 sequence header OBUs", () => {
    // 2560x1440 MUST upgrade Level 4.0 (av01.0.08M.08) to at least Level 5.1 (av01.0.13M.08)
    assert.equal(pickAv1CodecForSize(2560, 1440, "av01.0.08M.08"), "av01.0.13M.08");
    assert.equal(pickAv1CodecForSize(3840, 2160, "av01.0.08M.08"), "av01.0.13M.08");
    assert.equal(pickAv1CodecForSize(2560, 1440, "av01.0.12M.08"), "av01.0.12M.08");
    assert.equal(pickAv1CodecForSize(2560, 1440, "av01.0.13M.08"), "av01.0.13M.08");
    assert.equal(pickAv1CodecForSize(1920, 1080, "av01.0.08M.08"), "av01.0.08M.08");
    assert.equal(pickAv1CodecForSize(1920, 1080, null), "av01.0.09M.08");
    assert.equal(pickAv1CodecForSize(7680, 4320, "av01.0.13M.08"), "av01.0.17M.08");

    // VP9 level scaling
    assert.equal(pickVp9CodecForSize(2560, 1440, "vp09.00.31.08"), "vp09.00.51.08");
    assert.equal(pickVp9CodecForSize(1920, 1080, "vp09.00.31.08"), "vp09.00.41.08");
    assert.equal(pickVp9CodecForSize(1280, 720, "vp09.00.31.08"), "vp09.00.31.08");
    assert.equal(pickVp9CodecForSize(3840, 2160, "vp09.00.50.08"), "vp09.00.50.08");

    // Reduced still-picture AV1 OBU_SEQUENCE_HEADER (profile=0, still=1, reduced=1, level=13 -> av01.0.13M.08)
    // Header byte: 0b0_0001_0_1_0 = 0x0a, size=2, payload bits: 000 1 1 01101 000000 = 0x1b, 0x40
    const reducedSeq = new Uint8Array([0x0a, 0x02, 0x1b, 0x40]);
    assert.equal(parseAv1SequenceHeaderCodec(reducedSeq), "av01.0.13M.08");

    // Non-reduced AV1 OBU_SEQUENCE_HEADER (profile=0, still=0, reduced=0, timing=0, init_delay=0,
    // op_cnt_minus_1=0, idc=0 (12b), level=12 (01100), tier=1 (H) -> av01.0.12H.08)
    const bw = new BitWriter();
    bw.writeBits(0, 3); // profile
    bw.writeBit(0); // still
    bw.writeBit(0); // reduced
    bw.writeBit(0); // timing_info_present_flag
    bw.writeBit(0); // initial_display_delay_present_flag
    bw.writeBits(0, 5); // operating_points_cnt_minus_1
    bw.writeBits(0, 12); // operating_point_idc[0]
    bw.writeBits(12, 5); // seq_level_idx[0] = 5.0
    bw.writeBit(1); // seq_tier[0] = High
    const fullPayload = bw.toRbsp();
    const fullSeq = new Uint8Array(2 + fullPayload.length);
    fullSeq[0] = 0x0a;
    fullSeq[1] = fullPayload.length;
    fullSeq.set(fullPayload, 2);
    assert.equal(parseAv1SequenceHeaderCodec(fullSeq), "av01.0.12H.08");

    // Truncated / non-sequence OBU returns null safely
    assert.equal(parseAv1SequenceHeaderCodec(new Uint8Array([0x32, 0x02, 0x11, 0x22])), null);
    assert.equal(parseAv1SequenceHeaderCodec(new Uint8Array([0x0a, 0x05, 0x1b])), null);
  });

  it("keeps JS pending chunk backlog above Rust MAX_DOWNSTREAM_BURST_FRAMES (8)", () => {
    assert.equal(resolveMaxPendingJsChunks(2), 24);
    assert.equal(resolveMaxPendingJsChunks(1), 24);
    assert.equal(resolveMaxPendingJsChunks(4), 36);
    assert.ok(resolveMaxPendingJsChunks(2) > 8);
    assert.ok(resolveMaxPendingJsChunks(4) > 8);
  });

  it("resolves decoder mode and switches HardwareH264StreamDecoder live", () => {
    assert.equal(resolveDecoderHardwareAcceleration("auto", "prefer-hardware"), "prefer-hardware");
    assert.equal(resolveDecoderHardwareAcceleration("auto", "no-preference"), "no-preference");
    assert.equal(resolveDecoderHardwareAcceleration("hardware", "no-preference"), "prefer-hardware");
    assert.equal(resolveDecoderHardwareAcceleration("software", "prefer-hardware"), "prefer-software");

    let kfRequests = 0;
    const dec = new HardwareH264StreamDecoder(
      "avc1.64002a",
      () => {},
      () => {
        kfRequests += 1;
      },
      () => {},
      "prefer-hardware",
      null,
      undefined,
      { decoderMode: "auto" }
    );
    const internals = dec as unknown as {
      decoderMode: string;
      hardwareAcceleration: HardwareAcceleration;
      initialHardwareAcceleration: HardwareAcceleration;
      errorCount: number;
      consecutiveSilentStalls: number;
    };
    assert.equal(internals.decoderMode, "auto");
    assert.equal(internals.hardwareAcceleration, "prefer-hardware");

    // No-op when unchanged
    dec.setDecoderMode("auto", "prefer-hardware");
    assert.equal(kfRequests, 0);

    // Switching to software forces prefer-software, clears error counters, and requests IDR
    internals.errorCount = 3;
    internals.consecutiveSilentStalls = 2;
    dec.setDecoderMode("software", "prefer-hardware");
    assert.equal(internals.decoderMode, "software");
    assert.equal(internals.hardwareAcceleration, "prefer-software");
    assert.equal(internals.initialHardwareAcceleration, "prefer-software");
    assert.equal(internals.errorCount, 0);
    assert.equal(internals.consecutiveSilentStalls, 0);
    assert.equal(kfRequests, 1);

    // Switching back to hardware restores prefer-hardware
    dec.setDecoderMode("hardware", "no-preference");
    assert.equal(internals.decoderMode, "hardware");
    assert.equal(internals.hardwareAcceleration, "prefer-hardware");
    assert.equal(internals.initialHardwareAcceleration, "prefer-hardware");
    dec.dispose();
  });

  it("clears and restores AV1/VP9/HEVC alternative codecs across software <-> auto mode toggles", () => {
    const dec = new HardwareH264StreamDecoder(
      "avc1.64002a",
      () => {},
      () => {},
      () => {},
      "prefer-hardware",
      "hvc1.1.6.L150.B0",
      undefined,
      {
        av1Codec: "av01.0.08M.08",
        vp9Codec: "vp09.00.41.08",
        decoderMode: "auto",
      }
    );
    const internals = dec as unknown as {
      decoderMode: string;
      hardwareAcceleration: HardwareAcceleration;
      av1FallbackCodec: string | null;
      vp9FallbackCodec: string | null;
      hevcFallbackCodec: string | null;
      cachedHevcCodec: string | null;
    };
    assert.equal(internals.av1FallbackCodec, "av01.0.08M.08");
    assert.equal(internals.vp9FallbackCodec, "vp09.00.41.08");
    assert.equal(internals.hevcFallbackCodec, "hvc1.1.6.L150.B0");
    assert.equal(internals.cachedHevcCodec, "hvc1.1.6.L150.B0");

    dec.setDecoderMode("software", "prefer-hardware");
    dec.setAlternativeCodecs(null, null, null);
    assert.equal(internals.decoderMode, "software");
    assert.equal(internals.hardwareAcceleration, "prefer-software");
    assert.equal(internals.av1FallbackCodec, null);
    assert.equal(internals.vp9FallbackCodec, null);
    assert.equal(internals.hevcFallbackCodec, null);
    assert.equal(internals.cachedHevcCodec, null);

    dec.setDecoderMode("auto", "prefer-hardware");
    dec.setAlternativeCodecs("av01.0.12M.08", "vp09.00.50.08", "hvc1.1.6.L120.B0");
    assert.equal(internals.decoderMode, "auto");
    assert.equal(internals.hardwareAcceleration, "prefer-hardware");
    assert.equal(internals.av1FallbackCodec, "av01.0.12M.08");
    assert.equal(internals.vp9FallbackCodec, "vp09.00.50.08");
    assert.equal(internals.hevcFallbackCodec, "hvc1.1.6.L120.B0");
    assert.equal(internals.cachedHevcCodec, "hvc1.1.6.L120.B0");
    dec.dispose();
  });

  it("raises undersized HEVC general_level_idc to resolution floor in both codec and hvcC[12]", () => {
    assert.equal(minHevcLevelIdcForResolution(640, 360), 90);
    assert.equal(minHevcLevelIdcForResolution(1280, 720), 93);
    assert.equal(minHevcLevelIdcForResolution(720, 1600), 120);
    assert.equal(minHevcLevelIdcForResolution(1080, 2400), 150);
    assert.equal(minHevcLevelIdcForResolution(3840, 2160), 150);
    assert.equal(minHevcLevelIdcForResolution(4096, 2304), 153);

    const vps = new Uint8Array([0x40, 0x01, 0x0c, 0x01, 0xff]);
    const pps = new Uint8Array([0x44, 0x01, 0xc1, 0x72]);

    // MediaTek L93 @ 1080x2400 -> L150
    const sps93 = buildTestHevcSps({ vuiPresent: 0, levelIdc: 93 });
    const raised1080 = buildHvcCDecoderConfig(vps, sps93, pps, undefined, 1080, 2400);
    assert.equal(raised1080.codec, "hvc1.1.6.L150.B0");
    assert.equal(raised1080.hvcC[12], 150);

    // MediaTek L90 @ 720x1600 -> L120
    const sps90 = buildTestHevcSps({ vuiPresent: 0, levelIdc: 90 });
    const raised720 = buildHvcCDecoderConfig(vps, sps90, pps, undefined, 720, 1600);
    assert.equal(raised720.codec, "hvc1.1.6.L120.B0");
    assert.equal(raised720.hvcC[12], 120);

    // Valid higher level L153 @ 1080x2400 stays untouched
    const sps153 = buildTestHevcSps({ vuiPresent: 0, levelIdc: 153 });
    const untouched = buildHvcCDecoderConfig(vps, sps153, pps, undefined, 1080, 2400);
    assert.equal(untouched.codec, "hvc1.1.6.L153.B0");
    assert.equal(untouched.hvcC[12], 153);
  });
});

describe("AVC level floor and keyframe backoff", () => {
  it("raises bogus low AVC levels to the minimum required by size and fps", () => {
    assert.equal(resolveAvcCodecLevelIdc(10, 1080, 2400, 60), 0x33);
    assert.equal(resolveAvcCodecLevelIdc(0x2a, 1920, 1080, 60), 0x2a);
    assert.equal(resolveAvcCodecLevelIdc(0x34, 1080, 2400, 60), 0x34);
    assert.equal(resolveAvcCodecLevelIdc(10, 0, 0), 10);
  });

  it("backs off repeated keyframe requests and resets after a quiet gap", () => {
    assert.equal(nextKeyframeRequestBackoffMs(250, 100), 500);
    assert.equal(nextKeyframeRequestBackoffMs(1000, 100), 2000);
    assert.equal(nextKeyframeRequestBackoffMs(2000, 100), 2000);
    assert.equal(nextKeyframeRequestBackoffMs(2000, 5000), 250);
  });

  it("patches embedded High Profile SPS RBSP level_idc alongside avcC[3] and codec for 1080x2400", () => {
    const pps = new Uint8Array([0x68, 0xce, 0x3c, 0x80]);

    // (a) Bogus Level 1.0 (0x0a) High Profile SPS at 1080x2400 (68x150 MBs, cropRight=4 -> 1080px),
    // tested BOTH without VUI and with existing zero-reorder VUI (exercising the early-return guard).
    for (const vuiPresent of [0, 1] as const) {
      const bogusSps = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x0a,
        widthMbsMinus1: 67,
        heightMapUnitsMinus1: 149,
        cropRight: 4,
        vuiPresent,
        maxNumReorderFrames: vuiPresent === 1 ? 0 : undefined,
      });
      assert.equal(bogusSps[3], 0x0a);

      const built = buildAvcCDecoderConfig(bogusSps, pps, undefined, 1080, 2400);
      assert.equal(built.codec, "avc1.640033");
      assert.ok(built.avcC[3] >= 0x32, `expected avcC[3] >= 0x32, got 0x${built.avcC[3].toString(16)}`);
      assert.equal(built.avcC[3], 0x33);

      const spsLen = (built.avcC[6] << 8) | built.avcC[7];
      const embeddedSps = built.avcC.subarray(8, 8 + spsLen);
      assert.equal(embeddedSps[3], built.avcC[3]);
      assert.ok(embeddedSps[3] >= 0x2a);
      const parsedVui = parseVuiColor(embeddedSps);
      assert.equal(parsedVui.vuiPresent, 1);
      assert.equal(parsedVui.bitstreamRestriction, 1);
      assert.equal(parsedVui.maxNumReorderFrames, 0);
    }

    // End-to-end through HardwareH264StreamDecoder.decodePacket at 1080x2400
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const configuredConfigs: Array<{ codec: string; description?: Uint8Array }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { codec: string; description?: Uint8Array }): void {
        this.state = "configured";
        configuredConfigs.push({
          codec: cfg.codec,
          description: cfg.description ? new Uint8Array(cfg.description) : undefined,
        });
      }
      public decode(): void {}
      public close(): void {
        this.state = "closed";
      }
    }
    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    try {
      const bogusSps = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x0a,
        widthMbsMinus1: 67,
        heightMapUnitsMinus1: 149,
        cropRight: 4,
        vuiPresent: 1,
        maxNumReorderFrames: 0,
      });
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const nals = [bogusSps, pps, idr];
      let bodyLen = 0;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const pkt = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(pkt);
      const bytes = new Uint8Array(pkt);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 1080, true);
      dv.setUint32(8, 2400, true);
      dv.setUint32(12, 1, true);
      dv.setUint32(16, 1, true);
      let off = 20;
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }

      const dec = new HardwareH264StreamDecoder(
        "avc1.42e01e",
        () => {},
        () => {},
        () => {}
      );
      assert.equal(dec.decodePacket(pkt), true);
      assert.equal(configuredConfigs.length, 1);
      assert.equal(configuredConfigs[0].codec, "avc1.640033");
      const avcC = configuredConfigs[0].description!;
      assert.ok(avcC);
      assert.equal(avcC[3], 0x33);
      const spsLen = (avcC[6] << 8) | avcC[7];
      const embeddedSps = avcC.subarray(8, 8 + spsLen);
      assert.equal(embeddedSps[3], 0x33);
      const parsedVui = parseVuiColor(embeddedSps);
      assert.equal(parsedVui.bitstreamRestriction, 1);
      assert.equal(parsedVui.maxNumReorderFrames, 0);
      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }

    // (b) An SPS already at Level 5.1 (0x33) keeps 0x33 unchanged across 1080p and 1080x2400.
    const sps51 = buildTestSps({
      profileIdc: 100,
      levelIdc: 0x33,
      vuiPresent: 0,
    });
    const rewritten51 = rewriteH264SpsForZeroLatency(
      sps51,
      false,
      undefined,
      resolveAvcCodecLevelIdc(0x33, 1920, 1080)
    );
    assert.equal(rewritten51[3], 0x33);
    const built51At1080p = buildAvcCDecoderConfig(sps51, pps, undefined, 1920, 1080);
    assert.equal(built51At1080p.codec, "avc1.640033");
    assert.equal(built51At1080p.avcC[3], 0x33);
    const embedded51Len = (built51At1080p.avcC[6] << 8) | built51At1080p.avcC[7];
    assert.equal(built51At1080p.avcC.subarray(8, 8 + embedded51Len)[3], 0x33);
  });

  it("allows Android software H.264 fallback on 1080x2400 FHD+ while excluding 1440x3200 2K", () => {
    const g = globalThis as unknown as {
      navigator?: { userAgent: string };
    };
    const origDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      value: { userAgent: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36" },
      configurable: true,
    });

    try {
      const makeDecAt = (w: number, h: number) => {
        const dec = new HardwareH264StreamDecoder(
          "avc1.640033",
          () => {},
          () => {},
          () => {},
          "prefer-hardware"
        );
        const internals = dec as unknown as {
          configuredW: number;
          configuredH: number;
          configuredCodecKind: string;
          chunksSinceLastOutput: number;
          consecutiveSilentStalls: number;
          hardwareAcceleration: HardwareAcceleration;
          handleSilentStall: (reason: string) => boolean;
        };
        internals.configuredW = w;
        internals.configuredH = h;
        internals.configuredCodecKind = "h264";
        internals.chunksSinceLastOutput = 4;
        internals.consecutiveSilentStalls = 1; // next stall is streak=2
        internals.handleSilentStall("zero_output_chunk_watchdog");
        const hwAfter = internals.hardwareAcceleration;
        dec.dispose();
        return hwAfter;
      };

      // 1080x2400 (2,592,000 <= 1200 * 2560 = 3,072,000) -> switches to prefer-software
      assert.equal(makeDecAt(1080, 2400), "prefer-software");
      // 1440x3200 (4,608,000 > 1200 * 2560 = 3,072,000) -> stays prefer-hardware
      assert.equal(makeDecAt(1440, 3200), "prefer-hardware");
    } finally {
      if (origDesc) {
        Object.defineProperty(globalThis, "navigator", origDesc);
      } else {
        delete g.navigator;
      }
    }
  });
});
