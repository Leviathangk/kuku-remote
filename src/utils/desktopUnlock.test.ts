import {
  buildUpdatedDesktopUnlockPreference,
  DESKTOP_UNLOCK_PROBE_BUDGET_MS,
  isDesktopUnlockHostKind,
  resolveEffectiveDesktopUnlockPreference,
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
    assert.equal(isDesktopUnlockHostKind("mac_os_desktop"), true);
    assert.equal(isDesktopUnlockHostKind("macos_desktop"), true);
    assert.equal(isDesktopUnlockHostKind("linux_desktop"), true);
    assert.equal(isDesktopUnlockHostKind("android_phone"), false);
    assert.equal(isDesktopUnlockHostKind("ios_phone"), false);
    assert.equal(isDesktopUnlockHostKind("kukuvm_instance"), false);
    assert.equal(isDesktopUnlockHostKind(undefined), false);
    assert.equal(isDesktopUnlockHostKind(null), false);
  });

  it("binds and re-binds hostKey cleanly across toggle OFF->ON and password edits", () => {
    const pair = { host: "h1", key: "pk1" };
    // Initial enable binds unlockPair.key
    const enabled = buildUpdatedDesktopUnlockPreference({
      host: "h1",
      enabled: true,
      password: "secret",
      previous: undefined,
      unlockPair: pair,
    });
    assert.deepEqual(enabled, { enabled: true, password: "secret", hostKey: "pk1" });

    // Toggling OFF drops hostKey while keeping stored password text
    const disabled = buildUpdatedDesktopUnlockPreference({
      host: "h1",
      enabled: false,
      password: "secret",
      previous: enabled,
      unlockPair: pair,
    });
    assert.deepEqual(disabled, { enabled: false, password: "secret", hostKey: undefined });

    // Toggling back ON with unchanged password MUST re-bind unlockPair.key (#111 Bug 1B)
    const reEnabled = buildUpdatedDesktopUnlockPreference({
      host: "h1",
      enabled: true,
      password: "secret",
      previous: disabled,
      unlockPair: pair,
    });
    assert.deepEqual(reEnabled, { enabled: true, password: "secret", hostKey: "pk1" });

    // Legacy entry without hostKey binds unlockPair.key upon explicit re-save
    const legacyResaved = buildUpdatedDesktopUnlockPreference({
      host: "h1",
      enabled: true,
      password: "secret",
      previous: { enabled: true, password: "secret" },
      unlockPair: pair,
    });
    assert.deepEqual(legacyResaved, { enabled: true, password: "secret", hostKey: "pk1" });

    // Unchanged password with an already-bound hostKey preserves the previously bound key
    const unchangedBound = buildUpdatedDesktopUnlockPreference({
      host: "h1",
      enabled: true,
      password: "secret",
      previous: reEnabled,
      unlockPair: { host: "h1", key: "pk2" },
    });
    assert.deepEqual(unchangedBound, { enabled: true, password: "secret", hostKey: "pk1" });

    // Changing the password re-binds to the current unlockPair.key
    const passwordChanged = buildUpdatedDesktopUnlockPreference({
      host: "h1",
      enabled: true,
      password: "new-secret",
      previous: reEnabled,
      unlockPair: { host: "h1", key: "pk2" },
    });
    assert.deepEqual(passwordChanged, {
      enabled: true,
      password: "new-secret",
      hostKey: "pk2",
    });

    // Unpaired, mismatched host, or empty password leaves hostKey undefined
    assert.equal(
      buildUpdatedDesktopUnlockPreference({
        host: "h1",
        enabled: true,
        password: "secret",
        previous: undefined,
        unlockPair: null,
      }).hostKey,
      undefined
    );
    assert.equal(
      buildUpdatedDesktopUnlockPreference({
        host: "h1",
        enabled: true,
        password: "secret",
        previous: undefined,
        unlockPair: { host: "other-host", key: "pk1" },
      }).hostKey,
      undefined
    );
    assert.equal(
      buildUpdatedDesktopUnlockPreference({
        host: "h1",
        enabled: true,
        password: "",
        previous: reEnabled,
        unlockPair: pair,
      }).hostKey,
      undefined
    );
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
    (performance as { now: () => number }).now = () =>
      tick++ === 0 ? 100 : 100 + DESKTOP_UNLOCK_PROBE_BUDGET_MS + 100;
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

  it("backfills legacy unbound hostKey only for matching paired host while preserving existing key", () => {
    const pair = { host: "h1", key: "pk-new" };
    // Legacy <=0.1.9.044 enabled entry missing hostKey backfills verified unlockPair.key
    assert.deepEqual(
      resolveEffectiveDesktopUnlockPreference(
        "h1",
        { enabled: true, password: "secret" },
        pair
      ),
      { enabled: true, password: "secret", hostKey: "pk-new" }
    );
    // Existing bound hostKey is preserved without being overwritten
    assert.deepEqual(
      resolveEffectiveDesktopUnlockPreference(
        "h1",
        { enabled: true, password: "secret", hostKey: "pk-pinned" },
        pair
      ),
      { enabled: true, password: "secret", hostKey: "pk-pinned" }
    );
    // Disabled, empty password, or mismatched host never backfills
    assert.deepEqual(
      resolveEffectiveDesktopUnlockPreference(
        "h1",
        { enabled: false, password: "secret" },
        pair
      ),
      { enabled: false, password: "secret" }
    );
    assert.deepEqual(
      resolveEffectiveDesktopUnlockPreference(
        "h1",
        { enabled: true, password: "" },
        pair
      ),
      { enabled: true, password: "" }
    );
    assert.deepEqual(
      resolveEffectiveDesktopUnlockPreference(
        "h1",
        { enabled: true, password: "secret" },
        { host: "h2", key: "pk-other" }
      ),
      { enabled: true, password: "secret" }
    );
    assert.equal(resolveEffectiveDesktopUnlockPreference("h1", undefined, pair), undefined);
  });
});
