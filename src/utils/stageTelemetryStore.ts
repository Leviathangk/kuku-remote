import { useSyncExternalStore } from "react";

export interface StageTelemetrySnapshot {
  fps: number;
  width: number;
  height: number;
  liveSpeedKbps: number;
  sessionTrafficBytes: number;
  liveRttMs: number | null;
  pipelineDiag: string;
  hybridSharpCoveragePct: number;
  hybridTileDecodeMs: number;
  hybridTileKbps: number;
}

const DEFAULT_SNAPSHOT: StageTelemetrySnapshot = Object.freeze({
  fps: 0,
  width: 0,
  height: 0,
  liveSpeedKbps: 0,
  sessionTrafficBytes: 0,
  liveRttMs: null,
  pipelineDiag: "",
  hybridSharpCoveragePct: 0,
  hybridTileDecodeMs: 0,
  hybridTileKbps: 0,
});

let current: StageTelemetrySnapshot = { ...DEFAULT_SNAPSHOT };
const listeners = new Set<() => void>();

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

export function subscribeStageTelemetry(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getStageTelemetrySnapshot(): StageTelemetrySnapshot {
  return current;
}

export function updateStageTelemetry(patch: Partial<StageTelemetrySnapshot>): void {
  let changed = false;
  if (patch.fps !== undefined && patch.fps !== current.fps) changed = true;
  else if (patch.width !== undefined && patch.width !== current.width) changed = true;
  else if (patch.height !== undefined && patch.height !== current.height) changed = true;
  else if (patch.liveSpeedKbps !== undefined && patch.liveSpeedKbps !== current.liveSpeedKbps)
    changed = true;
  else if (
    patch.sessionTrafficBytes !== undefined &&
    patch.sessionTrafficBytes !== current.sessionTrafficBytes
  )
    changed = true;
  else if (patch.liveRttMs !== undefined && patch.liveRttMs !== current.liveRttMs) changed = true;
  else if (patch.pipelineDiag !== undefined && patch.pipelineDiag !== current.pipelineDiag)
    changed = true;
  else if (
    patch.hybridSharpCoveragePct !== undefined &&
    patch.hybridSharpCoveragePct !== current.hybridSharpCoveragePct
  )
    changed = true;
  else if (
    patch.hybridTileDecodeMs !== undefined &&
    patch.hybridTileDecodeMs !== current.hybridTileDecodeMs
  )
    changed = true;
  else if (patch.hybridTileKbps !== undefined && patch.hybridTileKbps !== current.hybridTileKbps)
    changed = true;
  if (!changed) return;
  current = {
    fps: patch.fps !== undefined ? patch.fps : current.fps,
    width: patch.width !== undefined ? patch.width : current.width,
    height: patch.height !== undefined ? patch.height : current.height,
    liveSpeedKbps: patch.liveSpeedKbps !== undefined ? patch.liveSpeedKbps : current.liveSpeedKbps,
    sessionTrafficBytes:
      patch.sessionTrafficBytes !== undefined
        ? patch.sessionTrafficBytes
        : current.sessionTrafficBytes,
    liveRttMs: patch.liveRttMs !== undefined ? patch.liveRttMs : current.liveRttMs,
    pipelineDiag: patch.pipelineDiag !== undefined ? patch.pipelineDiag : current.pipelineDiag,
    hybridSharpCoveragePct:
      patch.hybridSharpCoveragePct !== undefined
        ? patch.hybridSharpCoveragePct
        : current.hybridSharpCoveragePct,
    hybridTileDecodeMs:
      patch.hybridTileDecodeMs !== undefined
        ? patch.hybridTileDecodeMs
        : current.hybridTileDecodeMs,
    hybridTileKbps:
      patch.hybridTileKbps !== undefined ? patch.hybridTileKbps : current.hybridTileKbps,
  };
  notify();
}

export function resetStageTelemetry(): void {
  current = { ...DEFAULT_SNAPSHOT };
  notify();
}

export function useStageTelemetry(): StageTelemetrySnapshot {
  return useSyncExternalStore(
    subscribeStageTelemetry,
    getStageTelemetrySnapshot,
    () => DEFAULT_SNAPSHOT
  );
}
