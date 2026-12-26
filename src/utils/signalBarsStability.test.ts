import {
  computeRawSignalBars,
  createSignalBarsStabilityState,
  SIGNAL_BARS_DEGRADE_HOLD_MS,
  SIGNAL_BARS_RECOVER_HOLD_MS,
  stabilizeSignalBars,
  type RawSignalBarsInput,
} from "./signalBarsStability.ts";

interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (await import(NODE_ASSERT_SPEC)) as NodeAssertStrict;

const HEALTHY_LAN: RawSignalBarsInput = {
  connected: true,
  streamStale: false,
  effRttMs: 10,
  autoEquilibriumTier: 0,
  sessionState: "healthy",
};

describe("signalBarsStability", () => {
  it("preserves raw RTT, equilibrium, sessionState, and disconnect/stale thresholds", () => {
    assert.equal(computeRawSignalBars(HEALTHY_LAN), 3);
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, effRttMs: 64 }), 3);
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, effRttMs: 65 }), 2);
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, effRttMs: 150 }), 2);
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, effRttMs: 151 }), 1);
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, sessionState: "degraded" }), 2);
    assert.equal(
      computeRawSignalBars({ ...HEALTHY_LAN, autoEquilibriumTier: 4, effRttMs: 91 }),
      1
    );
    assert.equal(
      computeRawSignalBars({
        ...HEALTHY_LAN,
        autoEquilibriumTier: 4,
        sessionState: "degraded",
      }),
      1
    );
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, connected: false }), 1);
    assert.equal(computeRawSignalBars({ ...HEALTHY_LAN, streamStale: true }), 1);
  });

  it("snaps immediately to 1 bar on disconnect or streamStale", () => {
    let state = createSignalBarsStabilityState("host-a");
    let res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 1000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, connected: false },
      nowMs: 1050,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);

    // Also verify streamStale snaps immediately from green
    let staleState = createSignalBarsStabilityState("host-b");
    res = stabilizeSignalBars({
      state: staleState,
      input: HEALTHY_LAN,
      nowMs: 2000,
      sessionKey: "host-b",
    });
    assert.equal(res.bars, 3);
    staleState = res.nextState;

    res = stabilizeSignalBars({
      state: staleState,
      input: { ...HEALTHY_LAN, streamStale: true },
      nowMs: 2010,
      sessionKey: "host-b",
    });
    assert.equal(res.bars, 1);
  });

  it("suppresses single transient degraded polls and RTT spikes even across rapid re-renders", () => {
    let state = createSignalBarsStabilityState("host-a");
    let res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 1000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    // Single-poll transient degraded state with rapid UI re-renders (still < 1500ms)
    for (const ts of [2000, 2016, 2032, 2400, 3200]) {
      res = stabilizeSignalBars({
        state,
        input: { ...HEALTHY_LAN, sessionState: "degraded" },
        nowMs: ts,
        sessionKey: "host-a",
      });
      assert.equal(res.bars, 3);
      state = res.nextState;
    }

    // Next poll returns healthy -> never flickered orange
    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 3400,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    // Single transient 200ms RTT spike -> must not flash red
    res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, effRttMs: 200 },
      nowMs: 4000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 4900,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
  });

  it("transitions cleanly on sustained degradation and sustained recovery without 800ms green blink", () => {
    let state = createSignalBarsStabilityState("host-a");
    let res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 1000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    // Sustained degradation: orange at t=2000, worsens to red at t=2800, commits red at t=3500
    res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, effRttMs: 90 },
      nowMs: 2000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, effRttMs: 180 },
      nowMs: 2800,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, effRttMs: 180 },
      nowMs: 2000 + SIGNAL_BARS_DEGRADE_HOLD_MS,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    // Brief 800ms healthy blip while red must NOT blink green
    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 4000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 4800,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    // Drops back to red -> resets recovery timer
    res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, effRttMs: 190 },
      nowMs: 5000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    // Sustained recovery >= 1500ms transitions cleanly to green
    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 6000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 6000 + SIGNAL_BARS_RECOVER_HOLD_MS - 1,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 6000 + SIGNAL_BARS_RECOVER_HOLD_MS,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 3);
  });

  it("resets immediately to live signal state when switching hosts", () => {
    let state = createSignalBarsStabilityState("host-a");
    let res = stabilizeSignalBars({
      state,
      input: { ...HEALTHY_LAN, effRttMs: 200 },
      nowMs: 1000,
      sessionKey: "host-a",
    });
    assert.equal(res.bars, 1);
    state = res.nextState;

    res = stabilizeSignalBars({
      state,
      input: HEALTHY_LAN,
      nowMs: 1100,
      sessionKey: "host-b",
    });
    assert.equal(res.bars, 3);
  });
});
