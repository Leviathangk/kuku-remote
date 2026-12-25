interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;
import {
  applyPluginTheme,
  canDeliverPluginNotification,
  closePluginBinaryStream,
  collectHostDesignTokens,
  compressPluginBinary,
  decompressPluginBinary,
  detectMultiTouchSwipe,
  dispatchPluginSlotAction,
  getActivePluginThemeKey,
  getPluginHostGuardStyle,
  getPluginHudDockLayout,
  getPluginHudPolicy,
  getPluginInputPolicy,
  getPluginMediaQosPolicy,
  getPluginNetworkPolicy,
  getPluginSlotState,
  isSafeCssValue,
  isWithinMoveTolerance,
  listPluginGestures,
  normalizeCursorCssToShape,
  openPluginBinaryStream,
  openPluginFloatingPanel,
  publishStageLongPressProgress,
  publishStagePointerPosition,
  registerPluginGesture,
  registerPluginTheme,
  resetPluginHostGuardStyle,
  resetPluginHudDockLayout,
  resetPluginHudPolicy,
  resetPluginInputPolicy,
  revokePluginRuntimeResources,
  sanitizeHostGuardStyle,
  sanitizeSvgDataUri,
  sanitizeThemeTokens,
  setPluginHostGuardStyle,
  setPluginHudDockLayout,
  setPluginHudPolicy,
  setPluginInputPolicy,
  setPluginMediaQosPolicy,
  setPluginNetworkPolicy,
  setPluginSlotState,
  setPluginStageCursor,
  subscribePluginBusEvents,
  subscribeStageLongPressProgress,
  subscribeStagePointerPosition,
  validatePluginFetchUrl,
  writePluginBinaryStream,
} from "./pluginRuntimeBus.ts";

describe("pluginRuntimeBus (ABI v1.2)", () => {
  it("sanitizes theme pack tokens and blocks CSS injection", () => {
    assert.equal(isSafeCssValue("#0ea5e9"), true);
    assert.equal(isSafeCssValue("red; background:url(javascript:alert(1))"), false);
    const cleaned = sanitizeThemeTokens({
      "--primary": "#0ea5e9",
      "--evil": "#fff",
      "--background": "url(https://evil.example/bg.png)",
    });
    assert.deepEqual(cleaned, { "--primary": "#0ea5e9" });

    registerPluginTheme("dev.acme.theme", {
      id: "ocean",
      name: "Ocean",
      tokens: { "--primary": "#0ea5e9", "--bad": "1" },
    });
    assert.equal(applyPluginTheme("dev.acme.theme", "ocean"), true);
    assert.equal(getActivePluginThemeKey(), "dev.acme.theme:ocean");
    revokePluginRuntimeResources("dev.acme.theme");
    assert.equal(getActivePluginThemeKey(), null);
  });

  it("sanitizes host-guard banner theme style, clamps safe bounds, and resets on revoke", () => {
    const pid = "dev.acme.guardtheme";
    const safe = sanitizeHostGuardStyle(pid, {
      layoutPreset: "pill",
      background: "linear-gradient(135deg, #0f172a, #1e293b)",
      foreground: "url(javascript:alert(1))",
      borderWidthPx: 99,
      borderRadiusPx: 99,
      fontSizePx: 6,
      paddingX: 100,
      paddingY: 0,
      opacity: 0.1,
      size: {
        expanded: { width: 9999, height: 10 },
        collapsed: { width: 999, height: 999 },
        consent: { width: 50, height: 500 },
      },
    });
    assert.equal(safe.layoutPreset, "pill");
    assert.equal(safe.background, "linear-gradient(135deg, #0f172a, #1e293b)");
    assert.equal(safe.foreground, undefined);
    assert.equal(safe.borderWidthPx, 4);
    assert.equal(safe.borderRadiusPx, 24);
    assert.equal(safe.fontSizePx, 11);
    assert.equal(safe.paddingX, 24);
    assert.equal(safe.paddingY, 2);
    assert.equal(safe.opacity, 0.78);
    assert.deepEqual(safe.size?.expanded, { width: 840, height: 44 });
    assert.deepEqual(safe.size?.collapsed, { width: 280, height: 64 });
    assert.deepEqual(safe.size?.consent, { width: 420, height: 160 });

    registerPluginTheme(pid, {
      id: "neon",
      name: "Neon",
      mode: "dark",
      tokens: { "--card": "#0f172a" },
      hostGuard: { layoutPreset: "card", background: "#0f172a", size: { expanded: { width: 620, height: 68 } } },
    });
    assert.equal(applyPluginTheme(pid, "neon"), true);
    assert.equal(getPluginHostGuardStyle()?.layoutPreset, "card");
    assert.equal(getPluginHostGuardStyle()?.size?.expanded?.width, 620);

    setPluginHostGuardStyle(pid, { layoutPreset: "compact", opacity: 0.9 });
    assert.equal(getPluginHostGuardStyle()?.layoutPreset, "compact");
    assert.equal(getPluginHostGuardStyle()?.opacity, 0.9);

    revokePluginRuntimeResources(pid);
    assert.equal(getPluginHostGuardStyle(), null);
    resetPluginHostGuardStyle();
  });

  it("sanitizes SVG cursor data URIs and blocks script injection", () => {
    const okSvg = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'><circle r='6'/></svg>";
    const badSvg = "data:image/svg+xml,<svg><script>alert(1)</script></svg>";
    assert.ok(sanitizeSvgDataUri(okSvg));
    assert.equal(sanitizeSvgDataUri(badSvg), undefined);
    assert.equal(sanitizeSvgDataUri("https://evil.example/c.svg"), undefined);

    const spec = setPluginStageCursor("dev.acme.cur", {
      style: "custom_svg",
      svgDataUri: badSvg,
      sizePx: 999,
    });
    assert.equal(spec.style, "ring");
    assert.equal(spec.sizePx, 96);
    revokePluginRuntimeResources("dev.acme.cur");
  });

  it("recognizes multi-touch swipes and enforces long-press move tolerance", () => {
    assert.equal(isWithinMoveTolerance(6, 8, 10), true);
    assert.equal(isWithinMoveTolerance(12, 8, 10), false);
    assert.equal(detectMultiTouchSwipe(0, -80, 3), "three_finger_swipe_up");
    assert.equal(detectMultiTouchSwipe(90, 10, 3), "three_finger_swipe_right");
    assert.equal(detectMultiTouchSwipe(0, -80, 2), null);
    assert.equal(detectMultiTouchSwipe(0, -20, 3), null);

    registerPluginGesture("dev.acme.g", {
      id: "lp",
      trigger: "mouse_long_press",
      holdMs: 99999,
      action: "right_click",
    });
    assert.equal(listPluginGestures("dev.acme.g")[0]?.holdMs, 3000);
    revokePluginRuntimeResources("dev.acme.g");
    assert.equal(listPluginGestures("dev.acme.g").length, 0);
  });

  it("blocks SSRF targets and undeclared domains in validatePluginFetchUrl", () => {
    assert.equal(
      validatePluginFetchUrl("https://api.openai.com/v1/chat", ["net.https:api.openai.com"]).ok,
      true
    );
    assert.equal(
      validatePluginFetchUrl("https://sub.example.com/a", ["net.https:*.example.com"]).ok,
      true
    );
    assert.equal(
      validatePluginFetchUrl("http://api.openai.com/v1", ["net.https:api.openai.com"]).ok,
      false
    );
    assert.equal(
      validatePluginFetchUrl("https://127.0.0.1/admin", ["net.https:127.0.0.1"]).ok,
      false
    );
    assert.equal(
      validatePluginFetchUrl("https://10.0.0.1/internal", ["net.https:10.0.0.1"]).ok,
      false
    );
    assert.equal(
      validatePluginFetchUrl("https://evil.example/", ["net.https:api.openai.com"]).ok,
      false
    );
  });

  it("rate limits notifications, clamps network/QoS policies, and limits streams", () => {
    const t0 = 1_700_000_000_000;
    assert.equal(canDeliverPluginNotification("dev.acme.n", t0), true);
    assert.equal(canDeliverPluginNotification("dev.acme.n", t0 + 100), true);
    assert.equal(canDeliverPluginNotification("dev.acme.n", t0 + 200), true);
    assert.equal(canDeliverPluginNotification("dev.acme.n", t0 + 300), false);
    assert.equal(canDeliverPluginNotification("dev.acme.n", t0 + 7000), true);

    const np = setPluginNetworkPolicy({ relay_fallback_ms: 50, p2p_retry_limit: 99 });
    assert.equal(np.relay_fallback_ms, 400);
    assert.equal(np.p2p_retry_limit, 10);
    assert.equal(getPluginNetworkPolicy().relay_fallback_ms, 400);

    const qos = setPluginMediaQosPolicy({ target_fps: 240, max_bitrate_kbps: 100 });
    assert.equal(qos.target_fps, 144);
    assert.equal(qos.max_bitrate_kbps, 300);
    assert.equal(getPluginMediaQosPolicy().target_fps, 144);

    openPluginFloatingPanel({ pluginId: "dev.acme.f", width: 9999, height: 10 });
    const s = openPluginBinaryStream("dev.acme.f", "sync", "gzip");
    assert.equal(writePluginBinaryStream("dev.acme.f", s.streamId, "SGVsbG8=").ok, true);
    closePluginBinaryStream("dev.acme.f", s.streamId);
    revokePluginRuntimeResources("dev.acme.f");
  });

  it("publishes high-frequency cursor and long-press updates without state churn", () => {
    let seenPos: { x: number; y: number } | null = null;
    let seenLp: { x: number; y: number; progress: number } | null = null;
    const offPos = subscribeStagePointerPosition((p) => {
      seenPos = p;
    });
    const offLp = subscribeStageLongPressProgress((s) => {
      seenLp = s;
    });
    publishStagePointerPosition({ x: 120, y: 240 });
    publishStageLongPressProgress({ x: 120, y: 240, progress: 0.5 });
    assert.deepEqual(seenPos, { x: 120, y: 240 });
    assert.deepEqual(seenLp, { x: 120, y: 240, progress: 0.5 });
    publishStageLongPressProgress(null);
    assert.equal(seenLp, null);
    offPos();
    offLp();
  });

  it("manages ABI v1.3 dynamic slot states, dispatch actions, and revokes on cleanup", () => {
    const pid = "dev.acme.slotbus";
    setPluginSlotState(pid, "stage.toolbar", { badge: "2", active: false, label: "Sync" });
    assert.deepEqual(getPluginSlotState(pid, "stage.toolbar"), {
      badge: "2",
      active: false,
      label: "Sync",
    });

    let clickedActive: boolean | undefined;
    const offEv = subscribePluginBusEvents((ev) => {
      if (ev.name === "slot.clicked" && ev.targetPluginId === pid) {
        clickedActive = Boolean(ev.params.active);
      }
    });

    dispatchPluginSlotAction({
      pluginId: pid,
      slot: {
        id: "stage.toolbar",
        ui: { label: { en: "Sync", "zh-CN": "Sync" }, action: "toggle" },
      },
      title: "Sync",
      permissions: ["ui.toolbar"],
    });
    assert.equal(clickedActive, true);
    assert.equal(getPluginSlotState(pid, "stage.toolbar")?.active, true);

    dispatchPluginSlotAction({
      pluginId: pid,
      slot: {
        id: "stage.sidebar",
        entry: "ui/index.html",
        ui: { label: { en: "Drawer", "zh-CN": "Drawer" }, action: "open_drawer", drawer: { width: 400 } },
      },
      title: "Drawer",
      permissions: ["ui.workspace"],
    });
    dispatchPluginSlotAction({
      pluginId: pid,
      slot: {
        id: "device.action",
        entry: "ui/index.html",
        ui: { label: { en: "Modal", "zh-CN": "Modal" }, action: "open_modal" },
      },
      title: "Modal",
      permissions: ["ui.workspace"],
    });
    dispatchPluginSlotAction({
      pluginId: pid,
      slot: {
        id: "nav.workspace",
        entry: "ui/index.html",
        ui: { label: { en: "Space", "zh-CN": "Space" }, action: "open_workspace" },
      },
      title: "Space",
      permissions: ["ui.workspace"],
    });

    revokePluginRuntimeResources(pid);
    assert.equal(getPluginSlotState(pid, "stage.toolbar"), null);
    offEv();
  });

  it("sanitizes and persists ABI v1.4 input.policy, hud.policy, hud.dock, and cursor shapes", () => {
    const ip = setPluginInputPolicy({
      enableLeftClick: false,
      enableRightClick: false,
      enableWheel: true,
      rightLongPressMs: 99999,
      disableBuiltinLongPress: true,
      persistScope: "host",
    }, "host-a");
    assert.equal(ip.rightLongPressMs, 3000);
    assert.equal(getPluginInputPolicy("host-a").enableLeftClick, false);
    assert.equal(getPluginInputPolicy("host-a").enableWheel, true);
    assert.equal(getPluginInputPolicy("host-b").enableLeftClick, true);
    resetPluginInputPolicy("host-a");
    assert.equal(getPluginInputPolicy("host-a").enableLeftClick, true);

    const hp = setPluginHudPolicy({
      showImeHint: false,
      showImeShortcutBar: false,
      decoupleSystemIme: true,
      keepSideDockOnIme: true,
      topBarLeftAction: "collapse",
    });
    assert.equal(hp.showImeHint, false);
    assert.equal(hp.topBarLeftAction, "collapse");
    assert.equal(getPluginHudPolicy().keepSideDockOnIme, true);
    resetPluginHudPolicy();
    assert.equal(getPluginHudPolicy().topBarLeftAction, "disconnect");

    const dock = setPluginHudDockLayout({
      edge: "left",
      order: ["wheel", "kb", "bad id!", "wheel"],
      hiddenIds: ["tips"],
    });
    assert.equal(dock.edge, "left");
    assert.deepEqual(dock.order, ["wheel", "kb"]);
    assert.deepEqual(dock.hiddenIds, ["tips"]);
    assert.equal(getPluginHudDockLayout().edge, "left");
    assert.equal(resetPluginHudDockLayout().edge, "right");

    assert.equal(normalizeCursorCssToShape("text"), "ibeam");
    assert.equal(normalizeCursorCssToShape("ew-resize"), "resize");
    assert.equal(normalizeCursorCssToShape("none"), "hidden");
    assert.equal(normalizeCursorCssToShape("pointer"), "pointer");
    assert.equal(normalizeCursorCssToShape("default"), "default");
  });

  it("resolves dark and light design tokens accurately without reading stale opposite-theme styles", () => {
    const dark = collectHostDesignTokens("dark");
    assert.equal(dark.theme, "dark");
    assert.equal(dark.tokens["--kuku-bg"], "#0f172a");
    assert.equal(dark.tokens["--kuku-fg"], "#f8fafc");

    const light = collectHostDesignTokens("light");
    assert.equal(light.theme, "light");
    assert.equal(light.tokens["--kuku-bg"], "#f8fafc");
    assert.equal(light.tokens["--kuku-fg"], "#0f172a");
  });

  it("reverts owned policy overrides, themes, and notification windows on revoke", () => {
    const owner = "dev.acme.owner";
    registerPluginTheme(owner, { id: "t1", name: "T1", tokens: { "--primary": "#111" } });
    assert.equal(applyPluginTheme(owner, "t1"), true);
    setPluginInputPolicy({ enableLeftClick: false }, undefined, owner);
    setPluginHudPolicy({ showImeHint: false }, owner);
    setPluginHudDockLayout({ edge: "left", order: ["kb"] }, owner);
    setPluginNetworkPolicy({ route_mode: "relay_only" }, owner);
    setPluginMediaQosPolicy({ profile: "data_saver", target_fps: 30 }, owner);
    const t0 = 1_800_000_000_000;
    assert.equal(canDeliverPluginNotification(owner, t0), true);
    assert.equal(canDeliverPluginNotification(owner, t0 + 1), true);
    assert.equal(canDeliverPluginNotification(owner, t0 + 2), true);
    assert.equal(canDeliverPluginNotification(owner, t0 + 3), false);

    revokePluginRuntimeResources(owner);
    assert.equal(applyPluginTheme(owner, "t1"), false);
    assert.equal(getPluginInputPolicy().enableLeftClick, true);
    assert.equal(getPluginHudPolicy().showImeHint, true);
    assert.equal(getPluginHudDockLayout().edge, "right");
    assert.equal(getPluginNetworkPolicy().route_mode, "auto");
    assert.equal(getPluginMediaQosPolicy().profile, "auto");
    assert.equal(canDeliverPluginNotification(owner, t0 + 4), true);
  });

  it("supports Uint8Array binary streams and real gzip compression roundtrip", async () => {
    const pid = "dev.acme.bin";
    const s = openPluginBinaryStream(pid, "raw", "gzip");
    const raw = new TextEncoder().encode("kuku-binary-stream-".repeat(20));
    const wr = writePluginBinaryStream(pid, s.streamId, raw);
    assert.equal(wr.ok, true);
    assert.equal(wr.bytes, raw.byteLength);
    if (typeof CompressionStream !== "undefined" && typeof DecompressionStream !== "undefined") {
      const gz = await compressPluginBinary(raw, "gzip");
      assert.ok(gz.byteLength < raw.byteLength);
      const back = await decompressPluginBinary(gz, "gzip");
      assert.deepEqual(back, raw);
    }
    closePluginBinaryStream(pid, s.streamId);
    revokePluginRuntimeResources(pid);
  });
});
