/**
 * Dedicated Low-Latency Virtual Remote Audio Stream Decoder & WebAudio Scheduler (`OP_AUDIO_FRAME = 0x13`).
 *
 * Decodes self-healing 20ms Stereo IMA-ADPCM (`codec = 1`) and PCM16LE (`codec = 0`) frames from
 * `frame_ws` and schedules gapless interactive playback with automatic drift clamping (`<= 120ms`).
 */

const OP_AUDIO_FRAME = 0x13;
const AUDIO_HEADER_LEN = 16;
const CODEC_PCM16_LE = 0;
const CODEC_IMA_ADPCM_STEREO = 1;
const MAX_PENDING_RESUME_PACKETS = 4;

const GESTURE_UNLOCK_EVENTS = [
  "pointerdown",
  "pointerup",
  "click",
  "touchend",
  "keydown",
] as const;

const IMA_INDEX_TABLE = new Int8Array([
  -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
]);

const IMA_STEP_TABLE = new Int32Array([
  7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
  73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
  494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
  2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
  10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
]);

/**
 * Returns `true` on Apple WebKit (`WKWebView` on macOS / iOS / iPadOS and Safari).
 *
 * On WebKit, calling `AudioContext.suspend()` on an idle timer prevents subsequent asynchronous
 * `AudioContext.resume()` calls inside `WebSocket.onmessage` from resolving without a brand-new
 * synchronous user gesture (`click` / `pointerup` / `touchend` / `keydown`), permanently muting
 * remote audio whenever music starts playing after >3s of silence. CoreAudio natively idles an
 * empty `AudioContext` at ~0% CPU on macOS/iOS, whereas Windows WASAPI shared-mode streams benefit
 * from explicit 3s idle suspension in Chromium/WebView2.
 */
export function isWebKitAudioEngine(userAgent?: string): boolean {
  const ua =
    userAgent ?? (typeof navigator !== "undefined" ? navigator.userAgent ?? "" : "");
  if (!ua) return false;
  if (/(?:iPhone|iPad|iPod)/i.test(ua)) {
    return true;
  }
  return (
    /AppleWebKit/i.test(ua) &&
    !/(?:Chrome|Chromium|CriOS|Edg|OPR|Electron)/i.test(ua)
  );
}

export function isRemoteAudioPacket(buf: ArrayBuffer): boolean {
  if (buf.byteLength < AUDIO_HEADER_LEN) return false;
  const dv = new DataView(buf);
  if (dv.getUint8(0) !== OP_AUDIO_FRAME) return false;
  const payloadLen = dv.getUint16(14, true);
  return buf.byteLength === AUDIO_HEADER_LEN + payloadLen;
}

export class RemoteAudioStreamPlayer {
  private ctx: AudioContext | null = null;
  private gainNode: GainNode | null = null;
  private nextPlayTime = 0;
  private inFlightNodes = 0;
  private activeNodes = new Set<AudioBufferSourceNode>();
  private lastResumeAttemptAt = 0;
  private lastPacketAtMs = 0;
  private idleSuspendTimer: number | null = null;
  private readonly allowIdleSuspend: boolean;
  private primed = false;
  private resumeInFlight = false;
  private pendingPackets: ArrayBuffer[] = [];
  private enabled = true;
  private disposed = false;
  private unlockHandler: (() => void) | null = null;

  constructor(initialEnabled = true, allowIdleSuspendOverride?: boolean) {
    this.enabled = initialEnabled;
    this.allowIdleSuspend = allowIdleSuspendOverride ?? !isWebKitAudioEngine();
    if (typeof window !== "undefined") {
      this.unlockHandler = () => {
        if (!this.enabled || this.disposed) return;
        // Create & prime `AudioContext` synchronously inside the user gesture even BEFORE the
        // remote host emits its first `OP_AUDIO_FRAME` (e.g. while the user clicks inside a silent
        // macOS desktop to launch a music player), and use capture phase so child `stopPropagation()`
        // in stage overlays/toolbars never blocks WebAudio activation.
        const ctx = this.ensureContext();
        if (!ctx) return;
        const state = ctx.state as string;
        if (state !== "running") {
          this.tryResumeContext(ctx, true);
        } else {
          this.primeSilentBufferIfNeeded(ctx);
          this.flushPendingPackets();
        }
        this.ensureIdleSuspendTimer();
      };
      for (const evName of GESTURE_UNLOCK_EVENTS) {
        window.addEventListener(evName, this.unlockHandler, {
          capture: true,
          passive: true,
        });
      }
    }
  }

  private primeSilentBufferIfNeeded(ctx: AudioContext) {
    if (this.primed || this.disposed || !this.gainNode) return;
    if ((ctx.state as string) !== "running") return;
    try {
      const silent = ctx.createBuffer(1, 1, 22050);
      const src = ctx.createBufferSource();
      src.buffer = silent;
      src.connect(this.gainNode);
      src.onended = () => {
        try {
          src.disconnect();
        } catch {
          // ignore
        }
      };
      src.start(0);
      this.primed = true;
    } catch {
      // ignore
    }
  }

  private tryResumeContext(ctx: AudioContext, fromUserGesture: boolean) {
    if (this.disposed) return;
    const nowMs = typeof performance !== "undefined" ? performance.now() : Date.now();
    if (!fromUserGesture) {
      if (this.resumeInFlight && nowMs - this.lastResumeAttemptAt < 400) {
        return;
      }
      if (nowMs - this.lastResumeAttemptAt < 120) {
        return;
      }
    }
    this.lastResumeAttemptAt = nowMs;
    this.resumeInFlight = true;
    try {
      const p = ctx.resume();
      if (p && typeof p.then === "function") {
        void p
          .then(() => {
            this.resumeInFlight = false;
            if (this.disposed || !this.enabled || this.ctx !== ctx) return;
            this.primeSilentBufferIfNeeded(ctx);
            this.flushPendingPackets();
            this.ensureIdleSuspendTimer();
          })
          .catch(() => {
            this.resumeInFlight = false;
          });
      } else {
        this.resumeInFlight = false;
      }
    } catch {
      this.resumeInFlight = false;
    }
  }

  private clearIdleSuspendTimer() {
    if (this.idleSuspendTimer !== null && typeof window !== "undefined") {
      window.clearTimeout(this.idleSuspendTimer);
    }
    this.idleSuspendTimer = null;
  }

  private ensureIdleSuspendTimer(minDelayMs = 3000) {
    if (
      !this.allowIdleSuspend ||
      this.disposed ||
      typeof window === "undefined" ||
      this.idleSuspendTimer !== null
    ) {
      return;
    }
    this.idleSuspendTimer = window.setTimeout(() => {
      this.idleSuspendTimer = null;
      if (this.disposed || !this.ctx || !this.allowIdleSuspend) return;
      const nowMs = typeof performance !== "undefined" ? performance.now() : Date.now();
      const idleForMs = this.lastPacketAtMs > 0 ? nowMs - this.lastPacketAtMs : 3000;
      const remainingDrainMs = Math.max(0, (this.nextPlayTime - this.ctx.currentTime) * 1000);
      if (remainingDrainMs > 40 || idleForMs < 3000) {
        this.ensureIdleSuspendTimer(
          Math.max(250, Math.ceil(remainingDrainMs + Math.max(0, 3000 - idleForMs)))
        );
        return;
      }
      if ((this.ctx.state as string) === "running") {
        this.nextPlayTime = 0;
        void this.ctx.suspend().catch(() => {});
      }
    }, minDelayMs);
  }

  public setEnabled(on: boolean) {
    this.enabled = on;
    if (this.gainNode && this.ctx) {
      this.gainNode.gain.setValueAtTime(on ? 1.0 : 0.0, this.ctx.currentTime);
    }
    if (on) {
      const ctx = this.ensureContext();
      if (ctx) {
        if ((ctx.state as string) !== "running") {
          this.tryResumeContext(ctx, true);
        } else {
          this.primeSilentBufferIfNeeded(ctx);
          this.flushPendingPackets();
          this.ensureIdleSuspendTimer();
        }
      }
    } else {
      this.stop();
    }
  }

  private clearActiveNodes() {
    for (const node of this.activeNodes) {
      node.onended = null;
      try {
        node.stop();
      } catch {
        // ignore if not started or already stopped
      }
      try {
        node.disconnect();
      } catch {
        // ignore
      }
    }
    this.activeNodes.clear();
    this.inFlightNodes = 0;
  }

  public stop() {
    this.clearIdleSuspendTimer();
    this.pendingPackets.length = 0;
    this.clearActiveNodes();
    this.nextPlayTime = 0;
    if (this.ctx && this.gainNode) {
      this.gainNode.gain.setValueAtTime(0.0, this.ctx.currentTime);
    }
    if (this.allowIdleSuspend && this.ctx && (this.ctx.state as string) === "running") {
      void this.ctx.suspend().catch(() => {});
    }
  }

  private ensureContext(): AudioContext | null {
    if (this.disposed || typeof window === "undefined") return null;
    if (!this.ctx) {
      const AudioCtor =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
      if (!AudioCtor) return null;
      try {
        // Use the OS native output sample rate (e.g. 48kHz/44.1kHz on Windows WASAPI & macOS CoreAudio)
        // while creating 24kHz `AudioBuffer`s so WebAudio resamples cleanly without WASAPI APO crashes.
        this.ctx = new AudioCtor({
          latencyHint: "interactive",
        });
      } catch {
        try {
          this.ctx = new AudioCtor();
        } catch {
          return null;
        }
      }
      const createdCtx = this.ctx;
      this.gainNode = createdCtx.createGain();
      this.gainNode.gain.value = this.enabled ? 1.0 : 0.0;
      this.gainNode.connect(createdCtx.destination);
      createdCtx.onstatechange = () => {
        if (this.disposed || !this.enabled || this.ctx !== createdCtx) return;
        if ((createdCtx.state as string) === "running") {
          this.resumeInFlight = false;
          this.primeSilentBufferIfNeeded(createdCtx);
          this.flushPendingPackets();
          this.ensureIdleSuspendTimer();
        }
      };
    }
    this.ensureIdleSuspendTimer();
    return this.ctx;
  }

  private flushPendingPackets() {
    if (
      this.disposed ||
      !this.enabled ||
      !this.ctx ||
      !this.gainNode ||
      (this.ctx.state as string) !== "running" ||
      this.pendingPackets.length === 0
    ) {
      return;
    }
    const queued = this.pendingPackets.splice(0, this.pendingPackets.length);
    for (const pkt of queued) {
      this.decodeAndScheduleRunningPacket(this.ctx, this.gainNode, pkt);
    }
  }

  public enqueuePacket(buf: ArrayBuffer) {
    if (!this.enabled || this.disposed || buf.byteLength < AUDIO_HEADER_LEN) {
      return;
    }
    const dv = new DataView(buf);
    if (dv.getUint8(0) !== OP_AUDIO_FRAME) return;
    const samplesPerCh = dv.getUint16(12, true);
    const payloadLen = dv.getUint16(14, true);
    if (samplesPerCh === 0 || samplesPerCh > 4096) return;
    if (buf.byteLength < AUDIO_HEADER_LEN + payloadLen) return;

    const nowMs = typeof performance !== "undefined" ? performance.now() : Date.now();
    this.lastPacketAtMs = nowMs;

    const ctx = this.ensureContext();
    if (!ctx || !this.gainNode) return;
    const state = ctx.state as string;
    if (state !== "running") {
      // Retain a bounded 80ms ring while `ctx.resume()` resolves asynchronously so waking from
      // idle suspend or gesture unlock never drops the initial audio frames.
      if (this.pendingPackets.length >= MAX_PENDING_RESUME_PACKETS) {
        this.pendingPackets.shift();
      }
      this.pendingPackets.push(buf.byteLength === AUDIO_HEADER_LEN + payloadLen ? buf.slice(0) : buf.slice(0, AUDIO_HEADER_LEN + payloadLen));
      if (state === "suspended" || state === "interrupted") {
        this.tryResumeContext(ctx, false);
      }
      this.ensureIdleSuspendTimer();
      return;
    }

    if (this.pendingPackets.length > 0) {
      this.flushPendingPackets();
    }
    this.ensureIdleSuspendTimer();
    this.decodeAndScheduleRunningPacket(ctx, this.gainNode, buf);
  }

  private decodeAndScheduleRunningPacket(
    ctx: AudioContext,
    gainNode: GainNode,
    buf: ArrayBuffer
  ) {
    if (this.inFlightNodes >= 12) return;
    const dv = new DataView(buf);
    const codec = dv.getUint8(1);
    const channels = Math.max(1, Math.min(2, dv.getUint8(2)));
    const sampleRate = Math.max(8000, Math.min(48000, dv.getUint32(4, true) || 24000));
    const samplesPerCh = dv.getUint16(12, true);
    const payloadLen = dv.getUint16(14, true);
    if (samplesPerCh === 0 || samplesPerCh > 4096) return;
    if (buf.byteLength < AUDIO_HEADER_LEN + payloadLen) return;

    const audioBuf = ctx.createBuffer(channels, samplesPerCh, sampleRate);
    const left = audioBuf.getChannelData(0);
    const right = channels > 1 ? audioBuf.getChannelData(1) : left;
    const invScale = 1.0 / 32768.0;

    if (codec === CODEC_IMA_ADPCM_STEREO) {
      if (payloadLen < 8 + samplesPerCh) return;
      let predL = dv.getInt16(AUDIO_HEADER_LEN, true);
      let idxL = Math.max(0, Math.min(88, dv.getUint8(AUDIO_HEADER_LEN + 2)));
      let predR = dv.getInt16(AUDIO_HEADER_LEN + 4, true);
      let idxR = Math.max(0, Math.min(88, dv.getUint8(AUDIO_HEADER_LEN + 6)));
      const nibbles = new Uint8Array(buf, AUDIO_HEADER_LEN + 8, samplesPerCh);

      for (let i = 0; i < samplesPerCh; i++) {
        const byte = nibbles[i];
        const nl = byte & 0x0f;
        const stepL = IMA_STEP_TABLE[idxL];
        let diffL = stepL >> 3;
        if (nl & 4) diffL += stepL;
        if (nl & 2) diffL += stepL >> 1;
        if (nl & 1) diffL += stepL >> 2;
        predL += nl & 8 ? -diffL : diffL;
        if (predL > 32767) predL = 32767;
        else if (predL < -32768) predL = -32768;
        idxL += IMA_INDEX_TABLE[nl];
        if (idxL < 0) idxL = 0;
        else if (idxL > 88) idxL = 88;
        left[i] = predL * invScale;

        const nr = (byte >> 4) & 0x0f;
        const stepR = IMA_STEP_TABLE[idxR];
        let diffR = stepR >> 3;
        if (nr & 4) diffR += stepR;
        if (nr & 2) diffR += stepR >> 1;
        if (nr & 1) diffR += stepR >> 2;
        predR += nr & 8 ? -diffR : diffR;
        if (predR > 32767) predR = 32767;
        else if (predR < -32768) predR = -32768;
        idxR += IMA_INDEX_TABLE[nr];
        if (idxR < 0) idxR = 0;
        else if (idxR > 88) idxR = 88;
        right[i] = predR * invScale;
      }
    } else if (codec === CODEC_PCM16_LE) {
      const needBytes = samplesPerCh * channels * 2;
      if (payloadLen < needBytes) return;
      let off = AUDIO_HEADER_LEN;
      for (let i = 0; i < samplesPerCh; i++) {
        left[i] = dv.getInt16(off, true) * invScale;
        off += 2;
        if (channels > 1) {
          right[i] = dv.getInt16(off, true) * invScale;
          off += 2;
        }
      }
    } else {
      return;
    }

    const now = ctx.currentTime;
    if (this.nextPlayTime > now + 0.145) {
      // Stop queued nodes before clamping so ~110ms old audio never overlaps new audio.
      this.clearActiveNodes();
      this.nextPlayTime = now + 0.036;
    } else if (this.nextPlayTime < now) {
      // 36ms interactive jitter cushion after underrun.
      this.nextPlayTime = now + 0.036;
    }

    const src = ctx.createBufferSource();
    src.buffer = audioBuf;
    src.connect(gainNode);
    this.activeNodes.add(src);
    this.inFlightNodes = this.activeNodes.size;
    src.onended = () => {
      this.activeNodes.delete(src);
      this.inFlightNodes = this.activeNodes.size;
      try {
        src.disconnect();
      } catch {
        // ignore
      }
    };
    try {
      src.start(this.nextPlayTime);
      this.nextPlayTime += audioBuf.duration;
    } catch {
      this.activeNodes.delete(src);
      this.inFlightNodes = this.activeNodes.size;
      try {
        src.disconnect();
      } catch {
        // ignore
      }
    }
  }

  public dispose() {
    this.disposed = true;
    this.clearIdleSuspendTimer();
    this.pendingPackets.length = 0;
    this.clearActiveNodes();
    if (typeof window !== "undefined" && this.unlockHandler) {
      for (const evName of GESTURE_UNLOCK_EVENTS) {
        window.removeEventListener(evName, this.unlockHandler, { capture: true });
      }
      this.unlockHandler = null;
    }
    if (this.ctx) {
      this.ctx.onstatechange = null;
      void this.ctx.close().catch(() => {});
      this.ctx = null;
      this.gainNode = null;
    }
  }
}
