export type SignalBarsLevel = 1 | 2 | 3;

export const SIGNAL_BARS_DEGRADE_HOLD_MS = 1500;
export const SIGNAL_BARS_RECOVER_HOLD_MS = 1500;

export interface RawSignalBarsInput {
  connected: boolean;
  streamStale: boolean;
  effRttMs: number;
  autoEquilibriumTier: number;
  sessionState?: string | null;
}

export interface SignalBarsStabilityState {
  sessionKey: string;
  initialized: boolean;
  displayed: SignalBarsLevel;
  pendingDirection: "up" | "down" | null;
  pendingSinceMs: number;
}

export function createSignalBarsStabilityState(
  sessionKey = ""
): SignalBarsStabilityState {
  return {
    sessionKey,
    initialized: false,
    displayed: 3,
    pendingDirection: null,
    pendingSinceMs: 0,
  };
}

/**
 * Pure threshold mapping for stage link health bars (1 = red, 2 = orange, 3 = green).
 * Preserves existing RTT / equilibrium / sessionState thresholds unchanged.
 */
export function computeRawSignalBars(input: RawSignalBarsInput): SignalBarsLevel {
  const degraded = input.sessionState === "degraded";
  if (
    !input.connected ||
    input.streamStale ||
    input.effRttMs > 150 ||
    (input.autoEquilibriumTier >= 4 && (input.effRttMs > 90 || degraded))
  ) {
    return 1;
  }
  if (
    input.effRttMs >= 65 ||
    (input.autoEquilibriumTier >= 3 && degraded) ||
    degraded
  ) {
    return 2;
  }
  return 3;
}

/**
 * Hysteresis/hold filter preventing 1-poll GREEN/ORANGE/RED signal bar flicker.
 * - Disconnect (`!connected`) or `streamStale` snaps immediately to 1 bar (red).
 * - Degrading (`3 -> 2`, `3 -> 1`, `2 -> 1`) requires sustained degradation for
 *   `degradeHoldMs` (default 1500ms) so single transient RTT spikes or 1-poll
 *   `sessionState === "degraded"` blips do not flash orange/red.
 * - Recovering (`1 -> 2`, `1 -> 3`, `2 -> 3`) requires sustained healthy readings
 *   for `recoverHoldMs` (default 1500ms) so brief 800ms healthy blips do not blink green.
 */
export function stabilizeSignalBars(params: {
  state: SignalBarsStabilityState;
  input: RawSignalBarsInput;
  nowMs: number;
  sessionKey?: string;
  degradeHoldMs?: number;
  recoverHoldMs?: number;
}): { bars: SignalBarsLevel; nextState: SignalBarsStabilityState } {
  const {
    state,
    input,
    nowMs,
    sessionKey = state.sessionKey,
    degradeHoldMs = SIGNAL_BARS_DEGRADE_HOLD_MS,
    recoverHoldMs = SIGNAL_BARS_RECOVER_HOLD_MS,
  } = params;

  const rawBars = computeRawSignalBars(input);
  const immediateCritical = !input.connected || input.streamStale;

  if (!state.initialized || state.sessionKey !== sessionKey) {
    return {
      bars: rawBars,
      nextState: {
        sessionKey,
        initialized: true,
        displayed: rawBars,
        pendingDirection: null,
        pendingSinceMs: 0,
      },
    };
  }

  if (immediateCritical) {
    return {
      bars: 1,
      nextState: {
        sessionKey,
        initialized: true,
        displayed: 1,
        pendingDirection: null,
        pendingSinceMs: 0,
      },
    };
  }

  if (rawBars === state.displayed) {
    return {
      bars: state.displayed,
      nextState:
        state.pendingDirection === null
          ? state
          : {
              ...state,
              pendingDirection: null,
              pendingSinceMs: 0,
            },
    };
  }

  const direction: "up" | "down" = rawBars < state.displayed ? "down" : "up";
  const holdMs = direction === "down" ? degradeHoldMs : recoverHoldMs;

  if (state.pendingDirection !== direction || nowMs < state.pendingSinceMs) {
    return {
      bars: state.displayed,
      nextState: {
        ...state,
        pendingDirection: direction,
        pendingSinceMs: nowMs,
      },
    };
  }

  if (nowMs - state.pendingSinceMs >= holdMs) {
    return {
      bars: rawBars,
      nextState: {
        sessionKey,
        initialized: true,
        displayed: rawBars,
        pendingDirection: null,
        pendingSinceMs: 0,
      },
    };
  }

  return {
    bars: state.displayed,
    nextState: state,
  };
}
