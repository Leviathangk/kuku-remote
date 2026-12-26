interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
  rejects(fn: () => Promise<unknown>): Promise<void>;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  AUDIO_CODEC_IMA_ADPCM_MONO,
  AUDIO_UPLINK_FLAG_DTX,
  AUDIO_UPLINK_FLAG_PTT,
  AUDIO_UPLINK_HEADER_LEN,
  ImaAdpcmMonoEncoder,
  MicUplinkCaptureSession,
  OP_AUDIO_UPLINK_FRAME,
  resampleFloat32ToMonoI16,
} from "./micUplinkCapture.ts";

void describe("micUplinkCapture wire framing, DTX silence gate, and consent lifecycle", () => {
  void it("encodes KRP v1 16-byte LE OP_AUDIO_UPLINK_FRAME headers and clamps sample rate bounds", () => {
    const clampedLow = new ImaAdpcmMonoEncoder(4000);
    const clampedHigh = new ImaAdpcmMonoEncoder(96000);
    assert.equal(clampedLow.sampleRateHz, 8000);
    assert.equal(clampedHigh.sampleRateHz, 48000);

    const enc = new ImaAdpcmMonoEncoder(16000);
    assert.equal(enc.encodeFrame(new Int16Array(0)), null);
    assert.equal(enc.encodeFrame(new Int16Array(4097)), null);

    const voice = new Int16Array(320);
    for (let i = 0; i < voice.length; i += 1) {
      voice[i] = Math.round(Math.sin(i / 5) * 12000);
    }

    const pkt = enc.encodeFrame(voice, AUDIO_UPLINK_FLAG_PTT);
    assert.ok(pkt !== null);
    const view = new DataView(pkt.buffer, pkt.byteOffset, pkt.byteLength);
    assert.equal(pkt[0], OP_AUDIO_UPLINK_FRAME);
    assert.equal(pkt[1], AUDIO_CODEC_IMA_ADPCM_MONO);
    assert.equal(pkt[2], 1);
    assert.equal(pkt[3], AUDIO_UPLINK_FLAG_PTT);
    assert.equal(view.getUint32(4, true), 16000);
    assert.equal(view.getUint32(8, true), 1);
    assert.equal(view.getUint16(12, true), 320);
    const expectedPayloadLen = 4 + 160;
    assert.equal(view.getUint16(14, true), expectedPayloadLen);
    assert.equal(pkt.byteLength, AUDIO_UPLINK_HEADER_LEN + expectedPayloadLen);

    // Odd sample count packs final high nibble cleanly
    const oddVoice = new Int16Array([2000, -2000, 3500]);
    const oddPkt = enc.encodeFrame(oddVoice);
    assert.ok(oddPkt !== null);
    const oddView = new DataView(oddPkt.buffer, oddPkt.byteOffset, oddPkt.byteLength);
    assert.equal(oddView.getUint32(8, true), 2);
    assert.equal(oddView.getUint16(12, true), 3);
    assert.equal(oddView.getUint16(14, true), 4 + 2);
  });

  void it("emits 2 DTX comfort-tail packets on silence then suppresses transmission until speech resumes", () => {
    const enc = new ImaAdpcmMonoEncoder(16000, 48);
    const silent = new Int16Array(320);
    silent.fill(12);

    const tail1 = enc.encodeFrame(silent, AUDIO_UPLINK_FLAG_PTT);
    const tail2 = enc.encodeFrame(silent, AUDIO_UPLINK_FLAG_PTT);
    const suppressed = enc.encodeFrame(silent, AUDIO_UPLINK_FLAG_PTT);

    assert.ok(tail1 !== null);
    assert.ok(tail2 !== null);
    assert.equal(tail1[3], AUDIO_UPLINK_FLAG_PTT | AUDIO_UPLINK_FLAG_DTX);
    assert.equal(tail2[3], AUDIO_UPLINK_FLAG_PTT | AUDIO_UPLINK_FLAG_DTX);
    assert.equal(suppressed, null);

    // Active speech immediately re-arms the 2-packet DTX tail
    const active = new Int16Array(320);
    active.fill(4000);
    const activePkt = enc.encodeFrame(active);
    assert.ok(activePkt !== null);
    assert.equal(activePkt[3] & AUDIO_UPLINK_FLAG_DTX, 0);

    const nextTail1 = enc.encodeFrame(silent);
    const nextTail2 = enc.encodeFrame(silent);
    const nextSuppressed = enc.encodeFrame(silent);
    assert.ok(nextTail1 !== null);
    assert.ok(nextTail2 !== null);
    assert.equal(nextSuppressed, null);

    enc.reset();
    assert.ok(enc.encodeFrame(silent) !== null);
  });

  void it("resamples and clamps Float32 audio chunks to mono Int16", () => {
    assert.equal(resampleFloat32ToMonoI16(new Float32Array(0), 48000, 16000).length, 0);

    const sameRate = resampleFloat32ToMonoI16(new Float32Array([-1.8, -0.5, 0, 0.5, 1.8]), 16000, 16000);
    assert.equal(sameRate[0], -32768);
    assert.equal(sameRate[2], 0);
    assert.equal(sameRate[4], 32767);
    assert.ok(sameRate[1] < -16000 && sameRate[3] > 16000);

    // 48 kHz -> 16 kHz (3:1 ratio) on 960 samples yields 320 samples
    const src48k = new Float32Array(960);
    src48k.fill(0.25);
    const out16k = resampleFloat32ToMonoI16(src48k, 48000, 16000);
    assert.equal(out16k.length, 320);
    assert.equal(out16k[0], Math.round(0.25 * 32767));
    assert.equal(out16k[319], Math.round(0.25 * 32767));
  });

  void it("never auto-starts before explicit start(), rejects missing getUserMedia, and tears down tracks on stop()", async () => {
    const packets: Uint8Array[] = [];
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      writable: true,
      value: {},
    });

    const missingApiSession = new MicUplinkCaptureSession({
      sampleRateHz: 16000,
      mode: "push_to_talk",
      onPacket: (p) => packets.push(p),
    });
    assert.equal(missingApiSession.isRunning(), false);
    await assert.rejects(() => missingApiSession.start());
    assert.equal(missingApiSession.isRunning(), false);

    // Mock getUserMedia + AudioContext to verify 20ms framing, PTT flag, and track stop on teardown
    let trackStopped = 0;
    let audioProcessCb: ((ev: { inputBuffer: { getChannelData: (ch: number) => Float32Array } }) => void) | null = null;
    let ctxClosed = 0;

    const fakeStream = {
      getTracks: () => [
        {
          stop: () => {
            trackStopped += 1;
          },
        },
      ],
    };

    class FakeAudioContext {
      state = "suspended";
      sampleRate = 16000;
      destination = {};
      async resume(): Promise<void> {
        this.state = "running";
      }
      createMediaStreamSource() {
        return { connect: () => {}, disconnect: () => {} };
      }
      createScriptProcessor() {
        const node = {
          onaudioprocess: null as typeof audioProcessCb,
          connect: () => {},
          disconnect: () => {},
        };
        Object.defineProperty(node, "onaudioprocess", {
          get: () => audioProcessCb,
          set: (fn: typeof audioProcessCb) => {
            audioProcessCb = fn;
          },
        });
        return node;
      }
      createGain() {
        return { gain: { value: 1 }, connect: () => {}, disconnect: () => {} };
      }
      async close(): Promise<void> {
        ctxClosed += 1;
      }
    }

    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      writable: true,
      value: {
        mediaDevices: {
          getUserMedia: async () => fakeStream,
        },
      },
    });
    Object.defineProperty(globalThis, "window", {
      configurable: true,
      writable: true,
      value: { AudioContext: FakeAudioContext },
    });

    const live = new MicUplinkCaptureSession({
      sampleRateHz: 16000,
      mode: "push_to_talk",
      onPacket: (p) => packets.push(p),
    });
    await live.start();
    assert.equal(live.isRunning(), true);
    assert.ok(audioProcessCb !== null);

    const chunk = new Float32Array(640);
    chunk.fill(0.4);
    const cb: (ev: { inputBuffer: { getChannelData: (ch: number) => Float32Array } }) => void =
      audioProcessCb;
    cb({
      inputBuffer: { getChannelData: () => chunk },
    });
    // 640 samples @ 16kHz = two 20ms (320-sample) packets
    assert.equal(packets.length, 2);
    assert.equal(packets[0][3] & AUDIO_UPLINK_FLAG_PTT, AUDIO_UPLINK_FLAG_PTT);

    live.stop();
    assert.equal(live.isRunning(), false);
    assert.equal(trackStopped, 1);
    assert.equal(ctxClosed, 1);
  });
});
