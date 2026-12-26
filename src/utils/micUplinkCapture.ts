/**
 * Controller microphone uplink capture, 20 ms mono framing, silence gate (DTX),
 * and pure-TypeScript IMA-ADPCM Mono packetizer (`docs/29` §3.3 & §4).
 *
 * Wire format strictly matches `shared/kuku-proto/src/wire.rs`:
 * - Header (16 B, Little-Endian):
 *   `[0]`    = `OP_AUDIO_UPLINK_FRAME` (`0x14`)
 *   `[1]`    = `codec` (`AUDIO_CODEC_IMA_ADPCM_MONO` = `3`)
 *   `[2]`    = `channels` (`1`)
 *   `[3]`    = `flags` (`0x01` = DTX, `0x02` = PTT)
 *   `[4..8]` = `sample_rate_hz` (u32 LE)
 *   `[8..12]`= `seq` (u32 LE)
 *   `[12..14]`= `samples_per_channel` (u16 LE)
 *   `[14..16]`= `payload_len` (u16 LE)
 * - Payload: `[pred_i16_le(2B), idx_u8(1B), reserved_u8(1B), packed_nibbles...]`
 */

export const OP_AUDIO_UPLINK_FRAME = 0x14;
export const AUDIO_CODEC_PCM16_LE = 0;
export const AUDIO_CODEC_OPUS_MONO = 2;
export const AUDIO_CODEC_IMA_ADPCM_MONO = 3;
export const AUDIO_UPLINK_HEADER_LEN = 16;
export const AUDIO_UPLINK_FLAG_DTX = 0x01;
export const AUDIO_UPLINK_FLAG_PTT = 0x02;

export type MicUplinkMode = "continuous" | "push_to_talk";

const IMA_INDEX_TABLE = [
  -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
] as const;

const IMA_STEP_TABLE = [
  7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45,
  50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230,
  253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
  1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327,
  3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442,
  11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
  32767,
] as const;

function clamp(v: number, min: number, max: number): number {
  return v < min ? min : v > max ? max : v;
}

export class ImaAdpcmMonoEncoder {
  public readonly sampleRateHz: number;
  private seq = 0;
  private pred = 0;
  private idx = 0;
  private silentTailLeft = 2;
  private readonly silencePeakThreshold: number;

  constructor(sampleRateHz: number, silencePeakThreshold = 48) {
    this.sampleRateHz = clamp(Math.round(sampleRateHz), 8000, 48000);
    this.silencePeakThreshold = Math.max(0, silencePeakThreshold);
  }

  public reset(): void {
    this.pred = 0;
    this.idx = 0;
    this.silentTailLeft = 2;
  }

  private encodeNibble(sample: number): number {
    const step = IMA_STEP_TABLE[this.idx];
    let diff = sample - this.pred;
    let nib = 0;
    if (diff < 0) {
      nib = 8;
      diff = -diff;
    }
    let vpdiff = step >> 3;
    if (diff >= step) {
      nib |= 4;
      diff -= step;
      vpdiff += step;
    }
    if (diff >= step >> 1) {
      nib |= 2;
      diff -= step >> 1;
      vpdiff += step >> 1;
    }
    if (diff >= step >> 2) {
      nib |= 1;
      vpdiff += step >> 2;
    }
    this.pred = clamp(
      (nib & 8) !== 0 ? this.pred - vpdiff : this.pred + vpdiff,
      -32768,
      32767
    );
    this.idx = clamp(this.idx + IMA_INDEX_TABLE[nib], 0, 88);
    return nib & 0x0f;
  }

  public encodeFrame(monoPcm: Int16Array, extraFlags = 0): Uint8Array | null {
    const frames = monoPcm.length;
    if (frames === 0 || frames > 4096) return null;

    let peak = 0;
    for (let i = 0; i < frames; i++) {
      const a = Math.abs(monoPcm[i]);
      if (a > peak) peak = a;
    }
    let flags = extraFlags & ~AUDIO_UPLINK_FLAG_DTX;
    if (peak <= this.silencePeakThreshold) {
      if (this.silentTailLeft === 0) {
        this.pred = 0;
        this.idx = 0;
        return null;
      }
      this.silentTailLeft -= 1;
      flags |= AUDIO_UPLINK_FLAG_DTX;
    } else {
      this.silentTailLeft = 2;
    }

    this.seq = (this.seq + 1) >>> 0;
    if (this.seq === 0) this.seq = 1;

    const nibbleBytes = Math.ceil(frames / 2);
    const payloadLen = 4 + nibbleBytes;
    const out = new Uint8Array(AUDIO_UPLINK_HEADER_LEN + payloadLen);
    const view = new DataView(out.buffer);
    out[0] = OP_AUDIO_UPLINK_FRAME;
    out[1] = AUDIO_CODEC_IMA_ADPCM_MONO;
    out[2] = 1;
    out[3] = flags;
    view.setUint32(4, this.sampleRateHz, true);
    view.setUint32(8, this.seq, true);
    view.setUint16(12, frames, true);
    view.setUint16(14, payloadLen, true);

    view.setInt16(AUDIO_UPLINK_HEADER_LEN, this.pred, true);
    out[AUDIO_UPLINK_HEADER_LEN + 2] = this.idx;
    out[AUDIO_UPLINK_HEADER_LEN + 3] = 0;

    let writeIdx = AUDIO_UPLINK_HEADER_LEN + 4;
    for (let i = 0; i < frames; i += 2) {
      const n0 = this.encodeNibble(monoPcm[i]);
      const n1 = i + 1 < frames ? this.encodeNibble(monoPcm[i + 1]) : 0;
      out[writeIdx++] = (n0 & 0x0f) | ((n1 & 0x0f) << 4);
    }
    return out;
  }
}

export interface MicUplinkCaptureOptions {
  sampleRateHz?: 16000 | 48000;
  mode?: MicUplinkMode;
  echoCancellation?: boolean;
  onPacket: (packet: Uint8Array) => void;
  onError?: (err: Error) => void;
}

/**
 * Downsamples a mono `Float32Array` chunk linearly to `targetRate` and converts to `Int16Array`.
 */
export function resampleFloat32ToMonoI16(
  input: Float32Array,
  sourceRate: number,
  targetRate: number
): Int16Array {
  if (input.length === 0) return new Int16Array(0);
  if (sourceRate === targetRate) {
    const out = new Int16Array(input.length);
    for (let i = 0; i < input.length; i++) {
      out[i] = clamp(Math.round(input[i] * 32767), -32768, 32767);
    }
    return out;
  }
  const ratio = sourceRate / targetRate;
  const outLen = Math.max(1, Math.floor(input.length / ratio));
  const out = new Int16Array(outLen);
  for (let i = 0; i < outLen; i++) {
    const srcPos = i * ratio;
    const i0 = Math.floor(srcPos);
    const i1 = Math.min(input.length - 1, i0 + 1);
    const frac = srcPos - i0;
    const sample = input[i0] * (1 - frac) + input[i1] * frac;
    out[i] = clamp(Math.round(sample * 32767), -32768, 32767);
  }
  return out;
}

/**
 * Manages live browser/WebView microphone capture strictly after explicit user action (`docs/29` §1.2).
 * Never auto-starts on session connect; releasing/stopping immediately stops all MediaStreamTracks
 * and resets encoder/accumulator buffers.
 */
export class MicUplinkCaptureSession {
  private stream: MediaStream | null = null;
  private ctx: AudioContext | null = null;
  private source: MediaStreamAudioSourceNode | null = null;
  private processor: ScriptProcessorNode | null = null;
  private gain: GainNode | null = null;
  private encoder: ImaAdpcmMonoEncoder;
  private readonly ringBuf = new Int16Array(4096);
  private ringHead = 0;
  private ringTail = 0;
  private ringLen = 0;
  private readonly frameScratch: Int16Array;
  private resamplePhase = 0;
  private resampleLastSample = 0;
  private active = false;
  private disposed = false;
  private readonly targetSampleRate: 16000 | 48000;
  private readonly frameSamples: number;
  private readonly mode: MicUplinkMode;
  private readonly echoCancellation: boolean;
  private readonly onPacket: (packet: Uint8Array) => void;
  private readonly onError?: (err: Error) => void;

  constructor(opts: MicUplinkCaptureOptions) {
    this.targetSampleRate = opts.sampleRateHz === 48000 ? 48000 : 16000;
    this.frameSamples = this.targetSampleRate === 48000 ? 960 : 320;
    this.frameScratch = new Int16Array(this.frameSamples);
    this.mode = opts.mode ?? "continuous";
    this.echoCancellation = opts.echoCancellation !== false;
    this.encoder = new ImaAdpcmMonoEncoder(this.targetSampleRate);
    this.onPacket = opts.onPacket;
    this.onError = opts.onError;
  }

  public isRunning(): boolean {
    return this.active;
  }

  private resampleChunkContinuous(
    input: Float32Array,
    sourceRate: number,
    targetRate: number
  ): Int16Array {
    if (input.length === 0) return new Int16Array(0);
    if (sourceRate === targetRate) {
      const out = new Int16Array(input.length);
      for (let i = 0; i < input.length; i++) {
        out[i] = clamp(Math.round(input[i] * 32767), -32768, 32767);
      }
      this.resamplePhase = 0;
      this.resampleLastSample = input[input.length - 1];
      return out;
    }
    const ratio = sourceRate / targetRate;
    const out: number[] = [];
    let pos = this.resamplePhase;
    const prev = this.resampleLastSample;
    while (pos < input.length) {
      let sample: number;
      if (pos < 0) {
        const frac = pos + 1;
        sample = prev * (1 - frac) + input[0] * frac;
      } else {
        const i0 = Math.floor(pos);
        const i1 = i0 + 1;
        if (i1 >= input.length) break;
        const frac = pos - i0;
        sample = input[i0] * (1 - frac) + input[i1] * frac;
      }
      out.push(clamp(Math.round(sample * 32767), -32768, 32767));
      pos += ratio;
    }
    this.resamplePhase = pos - input.length;
    this.resampleLastSample = input[input.length - 1];
    return Int16Array.from(out);
  }

  public async start(): Promise<void> {
    if (this.active) return;
    this.disposed = false;
    this.resamplePhase = 0;
    this.resampleLastSample = 0;
    if (
      typeof navigator === "undefined" ||
      !navigator.mediaDevices ||
      typeof navigator.mediaDevices.getUserMedia !== "function"
    ) {
      throw new Error("Microphone capture API (getUserMedia) unavailable in this environment");
    }

    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        channelCount: 1,
        echoCancellation: this.echoCancellation,
        noiseSuppression: true,
        autoGainControl: true,
      },
      video: false,
    });
    if (this.disposed) {
      stream.getTracks().forEach((tr) => tr.stop());
      return;
    }

    let ctx: AudioContext | null = null;
    try {
      const AudioCtx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
      if (!AudioCtx) {
        throw new Error("Web Audio API (AudioContext) unavailable in this environment");
      }
      // Use native hardware sample rate so browsers/WebViews do not reject mismatched constraints.
      ctx = new AudioCtx();
      if (ctx.state === "suspended") {
        await ctx.resume();
      }
      if (this.disposed) {
        stream.getTracks().forEach((tr) => tr.stop());
        void ctx.close().catch(() => {});
        return;
      }
      const source = ctx.createMediaStreamSource(stream);
      const processor = ctx.createScriptProcessor(1024, 1, 1);
      const muteGain = ctx.createGain();
      muteGain.gain.value = 0;

      const captureCtx = ctx;
      const flags = this.mode === "push_to_talk" ? AUDIO_UPLINK_FLAG_PTT : 0;
      processor.onaudioprocess = (ev) => {
        if (!this.active || this.disposed) return;
        try {
          const ch0 = ev.inputBuffer.getChannelData(0);
          const pcm = this.resampleChunkContinuous(
            ch0,
            captureCtx.sampleRate,
            this.targetSampleRate
          );
          const cap = this.ringBuf.length;
          for (let i = 0; i < pcm.length; i++) {
            this.ringBuf[this.ringTail] = pcm[i];
            this.ringTail = (this.ringTail + 1) & (cap - 1);
            if (this.ringLen < cap) {
              this.ringLen += 1;
            } else {
              this.ringHead = (this.ringHead + 1) & (cap - 1);
            }
          }
          while (this.ringLen >= this.frameSamples) {
            for (let i = 0; i < this.frameSamples; i++) {
              this.frameScratch[i] = this.ringBuf[this.ringHead];
              this.ringHead = (this.ringHead + 1) & (cap - 1);
            }
            this.ringLen -= this.frameSamples;
            const pkt = this.encoder.encodeFrame(this.frameScratch, flags);
            if (pkt) {
              this.onPacket(pkt);
            }
          }
        } catch (err) {
          this.onError?.(err instanceof Error ? err : new Error(String(err)));
        }
      };

      source.connect(processor);
      processor.connect(muteGain);
      muteGain.connect(ctx.destination);

      this.stream = stream;
      this.ctx = ctx;
      this.source = source;
      this.processor = processor;
      this.gain = muteGain;
      this.active = true;
    } catch (err) {
      stream.getTracks().forEach((tr) => tr.stop());
      if (ctx) {
        void ctx.close().catch(() => {});
      }
      throw err;
    }
  }

  public stop(): void {
    this.disposed = true;
    this.active = false;
    this.ringHead = 0;
    this.ringTail = 0;
    this.ringLen = 0;
    this.resamplePhase = 0;
    this.resampleLastSample = 0;
    this.encoder.reset();
    try {
      this.processor?.disconnect();
    } catch {
      // ignore teardown errors
    }
    try {
      this.source?.disconnect();
    } catch {
      // ignore teardown errors
    }
    try {
      this.gain?.disconnect();
    } catch {
      // ignore teardown errors
    }
    if (this.processor) {
      this.processor.onaudioprocess = null;
    }
    this.processor = null;
    this.source = null;
    this.gain = null;
    if (this.stream) {
      this.stream.getTracks().forEach((tr) => tr.stop());
      this.stream = null;
    }
    if (this.ctx) {
      void this.ctx.close().catch(() => {});
      this.ctx = null;
    }
  }
}
