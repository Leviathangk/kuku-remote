import {
  nextSectionAfterHostCleared,
  resolveReconnectCompletionAction,
  shouldAutoExitOrphanStage,
  shouldEscalateZeroFrameReconnectToRelay,
  ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS,
} from "./stageReconnectGuard.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (actual: unknown, expected: unknown, message?: string) => void;
  };
}).default;

describe("stageReconnectGuard", () => {
  it("never disconnects a newly succeeded reconnect solely because effect cancelled flipped true", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: false,
        reconnectedConnected: true,
      }),
      "continue"
    );
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: false,
        manuallyDisconnected: false,
        reconnectedConnected: true,
      }),
      "continue"
    );
  });

  it("disconnects only when the user manually disconnected a connected host", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: false,
        manuallyDisconnected: true,
        reconnectedConnected: true,
      }),
      "disconnect_stale"
    );
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: true,
        reconnectedConnected: false,
      }),
      "abort_retry"
    );
  });

  it("aborts cleanly without disconnecting when cancelled before a connection succeeded", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: false,
        reconnectedConnected: false,
      }),
      "abort_retry"
    );
  });

  it("exits both stage and terminal back to devices when active host is cleared", () => {
    assert.equal(nextSectionAfterHostCleared("stage"), "devices");
    assert.equal(nextSectionAfterHostCleared("terminal"), "devices");
    assert.equal(nextSectionAfterHostCleared("devices"), "devices");
    assert.equal(nextSectionAfterHostCleared("settings"), "settings");
    assert.equal(nextSectionAfterHostCleared("files"), "files");
  });

  it("detects orphan stage in main window when either host or target is missing", () => {
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      true
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: true,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      true
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: true,
        hasHandoffHold: false,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: true,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: false,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: true,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "devices",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      false
    );
  });

  it("blocks zero-frame direct_p2p relay failover in onReconnect before 5000ms elapsed", () => {
    assert.equal(ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS, 5000);
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 0,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 3540,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 4999,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: Number.NaN,
      }),
      false
    );
  });

  it("allows zero-frame direct_p2p relay failover at >= 5000ms only when still zero-frame", () => {
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 5000,
      }),
      true
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 8200,
      }),
      true
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "official_relay",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 6000,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: true,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 6000,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 1,
        lastSeq: 0,
        elapsedMs: 6000,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 1,
        elapsedMs: 6000,
      }),
      false
    );
  });
});
