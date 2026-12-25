import { memo } from "react";
import { useStageTelemetry } from "../utils/stageTelemetryStore";

function formatTrafficBytes(bytes: number): string {
  if (bytes < 1024) return `${Math.max(0, Math.round(bytes))}B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)}KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)}MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)}GB`;
}

function formatSpeedKbps(kbps: number): string {
  if (kbps >= 1000) return `${(kbps / 1000).toFixed(1)}Mbps`;
  return `${Math.max(0, Math.round(kbps))}kbps`;
}

export interface StageTelemetryPillProps {
  className?: string;
  showTraffic?: boolean;
  showHybrid?: boolean;
}

export const StageTelemetryPill = memo(function StageTelemetryPill({
  className,
  showTraffic = false,
  showHybrid = false,
}: StageTelemetryPillProps) {
  const snap = useStageTelemetry();
  if (snap.width <= 0 && snap.fps <= 0 && snap.liveRttMs === null) {
    return null;
  }
  const hasHybrid = showHybrid && (snap.hybridSharpCoveragePct > 0 || snap.hybridTileKbps > 0);
  return (
    <span
      className={className ?? "inline-flex items-center gap-1.5 text-[11px] tabular-nums"}
      title={snap.pipelineDiag || undefined}
    >
      {snap.width > 0 && snap.height > 0 && (
        <span>
          {snap.width}x{snap.height}
        </span>
      )}
      {snap.fps > 0 && <span>{Math.round(snap.fps)}fps</span>}
      {snap.liveSpeedKbps > 0 && <span>{formatSpeedKbps(snap.liveSpeedKbps)}</span>}
      {snap.liveRttMs !== null && <span>{Math.round(snap.liveRttMs)}ms</span>}
      {showTraffic && snap.sessionTrafficBytes > 0 && (
        <span>{formatTrafficBytes(snap.sessionTrafficBytes)}</span>
      )}
      {hasHybrid && (
        <span>
          {Math.round(snap.hybridSharpCoveragePct)}% {snap.hybridTileDecodeMs.toFixed(1)}ms{" "}
          {formatSpeedKbps(snap.hybridTileKbps)}
        </span>
      )}
    </span>
  );
});
