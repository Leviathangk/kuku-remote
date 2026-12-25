export type AppMainSection =
  | "devices"
  | "wall"
  | "stage"
  | "apps"
  | "transfer"
  | "settings"
  | "terminal"
  | "assist";

export function nextSectionAfterHostCleared<T extends string>(sec: T): T | "devices" {
  return sec === "stage" || sec === "terminal" ? "devices" : sec;
}

export type ReconnectCompletionAction = "disconnect_stale" | "abort_retry" | "continue";

export interface ReconnectCompletionParams {
  cancelled: boolean;
  manuallyDisconnected: boolean;
  reconnectedConnected: boolean;
}

/**
 * Decides how an auto-reconnect loop should react after an async connect attempt resolves.
 *
 * Crucially, effect cleanup (`cancelled = true`) is NOT a signal to disconnect a freshly
 * established session: on Tauri/mobile, `install_connected_client` emits
 * `remote-hosts-transport-updated` before `connectRemoteHost` resolves, which triggers
 * `refreshHosts()` -> `needsStageAutoReconnect = false` -> cleanup.
 */
export function resolveReconnectCompletionAction(
  params: ReconnectCompletionParams
): ReconnectCompletionAction {
  if (params.manuallyDisconnected) {
    return params.reconnectedConnected ? "disconnect_stale" : "abort_retry";
  }
  if (params.cancelled) {
    return params.reconnectedConnected ? "continue" : "abort_retry";
  }
  return "continue";
}

export interface OrphanStageParams {
  isMainWindow: boolean;
  isStandalone: boolean;
  activeSection: string;
  hasActiveHost: boolean;
  hasActiveTarget: boolean;
  hasPendingStageConnect: boolean;
  hasHandoffHold: boolean;
}

/**
 * Belt-and-suspenders guard: main window must never remain stranded on the empty `"stage"`
 * card when there is no active host/target, pending connect, or handoff hold.
 */
export function shouldAutoExitOrphanStage(params: OrphanStageParams): boolean {
  return (
    params.isMainWindow &&
    !params.isStandalone &&
    params.activeSection === "stage" &&
    (!params.hasActiveHost || !params.hasActiveTarget) &&
    !params.hasPendingStageConnect &&
    !params.hasHandoffHold
  );
}

export const ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS = 5000;

export interface ZeroFrameReconnectRelayFailoverParams {
  transportKind: string | null | undefined;
  hasFirstFrame: boolean;
  renderedFrames: number;
  lastSeq: number;
  elapsedMs: number;
  minElapsedMs?: number;
}

/**
 * Guards `onReconnect` against prematurely escalating a newly connected `direct_p2p`
 * session to Relay (and tripping the media-blackhole cooldown) before the client's
 * 3.6s pre-first-frame UDP->TCP demote and Frame-0 IDR arrival have had time to succeed.
 */
export function shouldEscalateZeroFrameReconnectToRelay(
  params: ZeroFrameReconnectRelayFailoverParams
): boolean {
  const threshold =
    params.minElapsedMs ?? ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS;
  return (
    params.transportKind === "direct_p2p" &&
    !params.hasFirstFrame &&
    params.renderedFrames === 0 &&
    params.lastSeq === 0 &&
    Number.isFinite(params.elapsedMs) &&
    params.elapsedMs >= threshold
  );
}
