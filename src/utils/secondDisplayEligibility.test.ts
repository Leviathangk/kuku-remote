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

import type { ConnectedHostView, MeshNodeSummary, RemoteTargetSummary } from "../types/remote.ts";
import {
  buildEligibleSecondDisplayHosts,
  computeMatchedSecondDisplayResolution,
  isConnectedHostSecondDisplayEligible,
  isDesktopTargetSecondDisplayEligible,
  isMeshNodeSecondDisplayEligible,
  shouldAutoEnableHiDpi,
  snapDesktopSecondDisplayResolution,
} from "./secondDisplayEligibility.ts";

function makeTarget(
  nodeKind: RemoteTargetSummary["capabilities"]["node_kind"],
  opts: {
    supportsVirtualDisplay?: boolean;
    virtualDisplayReady?: boolean;
    supportsHideHostCursor?: boolean;
    supportsVmLifecycle?: boolean;
    hasDesktopCap?: boolean;
  } = {}
): RemoteTargetSummary {
  const withDesktop = opts.hasDesktopCap ?? true;
  return {
    id: "disp-0",
    name: "Primary",
    status: "running",
    resolution: [1920, 1080],
    refresh_rate: 60,
    android_api: 0,
    capabilities: {
      node_kind: nodeKind,
      media: {
        codecs: ["h264"],
        supports_yuv444: false,
        supports_audio_capture: true,
        max_refresh_rate: 120,
      },
      input: {
        multitouch_slots: 0,
        hid_keyboard: true,
        gamepad: true,
        relative_mouse: true,
        cursor_shape_sync: true,
      },
      transfer: { clipboard_sync: true, chunked_file_transfer: true },
      android: opts.supportsVmLifecycle
        ? {
            silent_apk_install: true,
            split_apks_install: true,
            launch_package: true,
            supports_root_su: false,
            supports_vm_lifecycle: true,
            supports_vm_hardware_ctl: true,
            supports_amoled_blackout_keepawake: false,
          }
        : null,
      desktop: withDesktop
        ? {
            monitor_count: 1,
            supports_session_lock: true,
            supports_uac_elevation: true,
            is_virtual: false,
            supports_virtual_display: opts.supportsVirtualDisplay ?? true,
            virtual_display_ready: opts.virtualDisplayReady,
            supports_hide_host_cursor: opts.supportsHideHostCursor ?? true,
            supports_power_control: true,
          }
        : null,
    },
  };
}

function makeConnectedHost(
  id: string,
  platform: string,
  targets: RemoteTargetSummary[],
  connected = true
): ConnectedHostView {
  return {
    host_id: id,
    host_name: `Host-${id}`,
    host_platform: platform,
    addr: "192.168.1.20:17589",
    connected,
    transport_kind: "direct_p2p",
    rtt_ms: 3,
    policy: {
      plan_id: "free",
      badge_label: "Free",
      max_bound_nodes: 10,
      max_concurrent_streams: 4,
      max_lan_fps: 120,
      max_wan_height_px: 1080,
      max_wan_fps: 60,
      max_stream_bitrate_kbps: 20000,
      relay_rate_limit_kbps: 5000,
      max_desktop_shortcuts: null,
      max_apk_upload_mb: 200,
      allow_cross_device_sync: true,
    },
    targets,
  };
}

function makeCloudNode(
  id: string,
  osPlatform: string,
  nodeKind: MeshNodeSummary["node_kind"],
  targets: RemoteTargetSummary[] = [],
  online = true,
  krpPort = 17589
): MeshNodeSummary {
  return {
    device_id: id,
    user_id: "u1",
    display_name: `Cloud-${id}`,
    os_platform: osPlatform,
    node_kind: nodeKind,
    online,
    krp_port: krpPort,
    requires_pin: false,
    last_seen_ms: 1000,
    targets,
    lan_addrs: [],
  };
}

void describe("secondDisplayEligibility virtual display & wireless extend-screen rules", () => {
  void it("accepts desktop targets supporting virtual displays and rejects mobile, VM, headless, and disabled targets", () => {
    assert.equal(isDesktopTargetSecondDisplayEligible(null), false);
    assert.equal(isDesktopTargetSecondDisplayEligible(undefined), false);

    assert.equal(isDesktopTargetSecondDisplayEligible(makeTarget("windows_desktop")), true);
    assert.equal(isDesktopTargetSecondDisplayEligible(makeTarget("mac_os_desktop")), true);
    assert.equal(isDesktopTargetSecondDisplayEligible(makeTarget("linux_desktop")), true);

    assert.equal(
      isDesktopTargetSecondDisplayEligible(
        makeTarget("windows_desktop", { supportsVirtualDisplay: false })
      ),
      false
    );
    assert.equal(
      isDesktopTargetSecondDisplayEligible(
        makeTarget("mac_os_desktop", { supportsVmLifecycle: true })
      ),
      false
    );

    for (const nonDesktop of [
      "android_device",
      "kuku_vm_instance",
      "linux_server",
      "harmony_os_mobile",
      "harmony_os_desktop",
    ] as const) {
      assert.equal(
        isDesktopTargetSecondDisplayEligible(makeTarget(nonDesktop, { hasDesktopCap: false })),
        false,
        `${nonDesktop} must never be eligible for desktop second display`
      );
    }
  });

  void it("deduplicates connected vs cloud nodes, excludes self/offline/zero-port/VM hosts, and preserves readiness flags", () => {
    const winTarget = makeTarget("windows_desktop", {
      virtualDisplayReady: true,
      supportsHideHostCursor: false,
    });
    const vmTarget = makeTarget("kuku_vm_instance", {
      supportsVmLifecycle: true,
      hasDesktopCap: false,
    });

    const connectedWin = makeConnectedHost("host-win", "Windows 11", [winTarget], true);
    const disconnectedMac = makeConnectedHost("host-mac-disc", "macOS", [], false);
    const selfHost = makeConnectedHost("host-self", "macOS", [makeTarget("mac_os_desktop")], true);
    const vmHost = makeConnectedHost("host-vm", "macOS", [vmTarget], true);
    const androidHost = makeConnectedHost(
      "host-android",
      "Android 15",
      [makeTarget("android_device", { hasDesktopCap: false })],
      true
    );

    assert.equal(isConnectedHostSecondDisplayEligible(connectedWin), true);
    assert.equal(isConnectedHostSecondDisplayEligible(vmHost), false);
    assert.equal(isConnectedHostSecondDisplayEligible(androidHost), false);

    const cloudDupWin = makeCloudNode("host-win", "Windows 11", "windows_desktop");
    const cloudMacOnline = makeCloudNode("host-mac-cloud", "macOS 15", "mac_os_desktop");
    const cloudLinuxOffline = makeCloudNode("host-lin-off", "Linux", "linux_desktop", [], false);
    const cloudZeroPort = makeCloudNode("host-zero-port", "Windows", "windows_desktop", [], true, 0);
    const cloudHeadless = makeCloudNode("host-srv", "Linux", "linux_server");
    const cloudSelf = makeCloudNode("host-self", "macOS", "mac_os_desktop");

    assert.equal(isMeshNodeSecondDisplayEligible(cloudMacOnline), true);
    assert.equal(isMeshNodeSecondDisplayEligible(cloudHeadless), false);

    const eligible = buildEligibleSecondDisplayHosts(
      [connectedWin, disconnectedMac, selfHost, vmHost, androidHost],
      [cloudDupWin, cloudMacOnline, cloudLinuxOffline, cloudZeroPort, cloudHeadless, cloudSelf],
      "host-self"
    );

    assert.deepEqual(
      eligible.map((e) => e.id),
      ["host-win", "host-mac-cloud"]
    );
    assert.equal(eligible[0]?.virtualDisplayReady, true);
    assert.equal(eligible[0]?.supportsHideHostCursor, false);
    assert.ok(eligible[0]?.connectedHost);
    assert.equal(eligible[1]?.virtualDisplayReady, null);
    assert.equal(eligible[1]?.supportsHideHostCursor, true);
    assert.ok(eligible[1]?.cloudNode);
  });

  void it("snaps near-standard display dimensions and clamps matched HiDPI resolutions cleanly", () => {
    // Within tolerance -> snaps to 1920x1080 or 2560x1600
    assert.deepEqual(snapDesktopSecondDisplayResolution(1912, 1068), {
      width: 1920,
      height: 1080,
    });
    assert.deepEqual(snapDesktopSecondDisplayResolution(2548, 1584), {
      width: 2560,
      height: 1600,
    });
    // Far outside tolerance (e.g., ultra-wide 3440x1440) -> preserved verbatim
    assert.deepEqual(snapDesktopSecondDisplayResolution(3440, 1440), {
      width: 3440,
      height: 1440,
    });

    // Headless / no-window fallback
    Object.defineProperty(globalThis, "window", {
      configurable: true,
      writable: true,
      value: undefined,
    });
    assert.deepEqual(computeMatchedSecondDisplayResolution(true), {
      width: 1920,
      height: 1080,
      hiDpi: true,
    });

    // Retina window (1440x900 @ 2x DPR -> 2880x1800, within 3840 ceiling, even dimensions)
    Object.defineProperty(globalThis, "window", {
      configurable: true,
      writable: true,
      value: {
        devicePixelRatio: 2,
        innerWidth: 1280,
        innerHeight: 800,
        screen: { width: 1440, height: 900 },
      },
    });
    assert.equal(shouldAutoEnableHiDpi(false), true);
    assert.deepEqual(computeMatchedSecondDisplayResolution(false), {
      width: 2560,
      height: 1600,
      hiDpi: true,
    });

    // 1x DPR desktop monitor -> hiDpi false on Windows/Linux, true when targeting macOS host
    Object.defineProperty(globalThis, "window", {
      configurable: true,
      writable: true,
      value: {
        devicePixelRatio: 1,
        innerWidth: 1920,
        innerHeight: 1080,
        screen: { width: 1920, height: 1080 },
      },
    });
    assert.equal(shouldAutoEnableHiDpi(false), false);
    assert.equal(shouldAutoEnableHiDpi(true), true);
  });
});
