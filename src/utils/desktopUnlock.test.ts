import {
  isDesktopUnlockHostKind,
  unlockDesktopVerified,
  unlockOnFirstFrame,
} from "./desktopUnlock.ts";

interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (await import(NODE_ASSERT_SPEC)) as NodeAssertStrict;

describe("desktopUnlock", () => {
  it("matches only desktop host node kinds", () => {
    assert.equal(isDesktopUnlockHostKind("windows_desktop"), true);
    assert.equal(isDesktopUnlockHostKind("macos_desktop"), true);
    assert.equal(isDesktopUnlockHostKind("linux_desktop"), true);
    assert.equal(isDesktopUnlockHostKind("android_phone"), false);
    assert.equal(isDesktopUnlockHostKind("ios_phone"), false);
    assert.equal(isDesktopUnlockHostKind("kukuvm_instance"), false);
    assert.equal(isDesktopUnlockHostKind(undefined), false);
    assert.equal(isDesktopUnlockHostKind(null), false);
  });

  it("skips auto-unlock when disabled, unpaired, or empty", async () => {
    const calls: Array<string | null> = [];
    const submit = async (_h: string, _t: string, _k: string, pwd: string | null) => {
      calls.push(pwd);
      return true;
    };
    await unlockOnFirstFrame("h1", "t1", undefined, () => true, submit);
    await unlockOnFirstFrame(
      "h1",
      "t1",
      { enabled: false, password: "pw", hostKey: "pk1" },
      () => true,
      submit
    );
    await unlockOnFirstFrame(
      "h1",
      "t1",
      { enabled: true, password: "pw" },
      () => true,
      submit
    );
    await unlockOnFirstFrame(
      "h1",
      "t1",
      { enabled: true, password: "", hostKey: "pk1" },
      () => true,
      submit
    );
    assert.deepEqual(calls, []);
  });

  it("runs probe then single-shot commit when ready", async () => {
    const calls: Array<string | null> = [];
    await unlockOnFirstFrame(
      "h1",
      "display-0",
      { enabled: true, password: "secret", hostKey: "pk1" },
      () => true,
      async (_h, _t, _k, pwd) => {
        calls.push(pwd);
        return true;
      }
    );
    assert.deepEqual(calls, [null, "secret"]);
  });

  it("cancels before submit if host is not ready, cancelled during probe, or timed out", async () => {
    const notReadyCalls: Array<string | null> = [];
    await unlockOnFirstFrame(
      "h1",
      "display-0",
      { enabled: true, password: "secret", hostKey: "pk1" },
      () => true,
      async (_h, _t, _k, pwd) => {
        notReadyCalls.push(pwd);
        return false;
      }
    );
    assert.deepEqual(notReadyCalls, [null]);

    let active = true;
    const cancelCalls: Array<string | null> = [];
    await unlockOnFirstFrame(
      "h1",
      "display-0",
      { enabled: true, password: "secret", hostKey: "pk1" },
      () => active,
      async (_h, _t, _k, pwd) => {
        cancelCalls.push(pwd);
        active = false;
        return true;
      }
    );
    assert.deepEqual(cancelCalls, [null]);

    const origNow = performance.now.bind(performance);
    let tick = 0;
    (performance as { now: () => number }).now = () => (tick++ === 0 ? 100 : 4200);
    const timeoutCalls: Array<string | null> = [];
    try {
      await unlockOnFirstFrame(
        "h1",
        "display-0",
        { enabled: true, password: "secret", hostKey: "pk1" },
        () => true,
        async (_h, _t, _k, pwd) => {
          timeoutCalls.push(pwd);
          return true;
        }
      );
    } finally {
      (performance as { now: () => number }).now = origNow;
    }
    assert.deepEqual(timeoutCalls, [null]);
  });

  it("returns explicit outcomes for manual verified unlock", async () => {
    assert.equal(
      await unlockDesktopVerified("h1", "d0", undefined, "pw", async () => true),
      "unpaired"
    );
    assert.equal(
      await unlockDesktopVerified("h1", "d0", "pk1", "", async () => true),
      "unpaired"
    );
    assert.equal(
      await unlockDesktopVerified("h1", "d0", "pk1", "pw", async () => false),
      "not_ready"
    );
    assert.equal(
      await unlockDesktopVerified("h1", "d0", "pk1", "pw", async (_h, _t, _k, pwd) => pwd === null),
      "not_ready"
    );
    const calls: Array<string | null> = [];
    assert.equal(
      await unlockDesktopVerified("h1", "d0", "pk1", "pw", async (_h, _t, _k, pwd) => {
        calls.push(pwd);
        return true;
      }),
      "submitted"
    );
    assert.deepEqual(calls, [null, "pw"]);
  });
});
