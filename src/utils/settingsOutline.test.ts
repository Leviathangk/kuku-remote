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
const NODE_FS_SPEC: string = "node:fs";
const NODE_PATH_SPEC: string = "node:path";
const NODE_URL_SPEC: string = "node:url";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;
const fs = (await import(NODE_FS_SPEC)) as {
  default: { readFileSync(p: string, enc: string): string };
};
const path = (await import(NODE_PATH_SPEC)) as {
  default: { resolve(...parts: string[]): string; dirname(p: string): string };
};
const { fileURLToPath } = (await import(NODE_URL_SPEC)) as {
  fileURLToPath(url: string): string;
};

import { OFFICIAL_PLUGIN_CATALOG } from "../plugins/officialCatalog.ts";
import {
  CLEAN_CORE_SETTINGS_MENUS,
  buildDesktopSettingsOutline,
  getPrivateNetDisclosureIds,
  normalizeCleanSettingsMenu,
  resolveActiveOutlineSection,
  searchSettingsCatalog,
  type SettingsOutlineFlags,
} from "./settingsOutline.ts";

const desktopNativeFlags: SettingsOutlineFlags = {
  isNativeMobilePlatform: false,
  isWebRuntime: false,
  privateCloudEnabled: false,
  agentSupported: true,
  hostListening: true,
  hasTerminalAndMcp: true,
  hasMcpGateway: true,
  mcpGatewayRunning: false,
  remotePowerActive: false,
  signedIn: true,
};

void describe("Clean Core 4-tab settings outline", () => {
  void it("exposes all 4 core tabs and consolidated core outline sections when 0 plugins are enabled", () => {
    assert.deepEqual(CLEAN_CORE_SETTINGS_MENUS, [
      "general",
      "display",
      "security",
      "account",
    ]);

    const general = buildDesktopSettingsOutline("general", desktopNativeFlags);
    const display = buildDesktopSettingsOutline("display", desktopNativeFlags);
    const security = buildDesktopSettingsOutline("security", desktopNativeFlags);
    const account = buildDesktopSettingsOutline("account", desktopNativeFlags);

    assert.deepEqual(
      general.map((i) => i.id),
      [
        "sec-general-appearance",
        "sec-host-startup",
        "sec-shortcuts-custom",
        "sec-general-shortcuts",
        "sec-general-bosskey",
      ]
    );
    assert.deepEqual(
      display.map((i) => i.id),
      [
        "sec-display-virtual",
        "sec-display-stage",
        "sec-display-clipboard-audio",
        "sec-display-codec",
        "sec-general-network-profile",
        "sec-general-labs",
        "sec-net-connection",
      ]
    );
    assert.deepEqual(
      security.map((i) => i.id),
      [
        "sec-perm-system",
        "sec-sec-host-access",
        "sec-sec-host-totp",
        "sec-sec-file-scope",
        "sec-sec-remote-power",
        "sec-sec-app-lock",
      ]
    );
    assert.deepEqual(
      account.map((i) => i.id),
      ["sec-account-profile", "sec-about-app"]
    );
  });

  void it("adapts general tab for web and mobile runtimes", () => {
    const webGeneral = buildDesktopSettingsOutline("general", {
      ...desktopNativeFlags,
      isWebRuntime: true,
    });
    assert.deepEqual(
      webGeneral.map((i) => i.id),
      [
        "sec-general-appearance",
        "sec-general-web-state",
        "sec-shortcuts-custom",
        "sec-general-shortcuts",
      ]
    );

    const mobileGeneral = buildDesktopSettingsOutline("general", {
      ...desktopNativeFlags,
      isNativeMobilePlatform: true,
    });
    assert.deepEqual(
      mobileGeneral.map((i) => i.id),
      ["sec-general-appearance"]
    );
  });

  void it("uses neutral about label in store channel and update label on website channel", () => {
    const webAccount = buildDesktopSettingsOutline("account", {
      ...desktopNativeFlags,
      isStoreChannel: false,
    });
    assert.equal(webAccount[1]?.labelKey, "desk.secAboutUpdate");

    const storeAccount = buildDesktopSettingsOutline("account", {
      ...desktopNativeFlags,
      isStoreChannel: true,
    });
    assert.equal(storeAccount[1]?.labelKey, "desk.secAboutApp");
  });

  void it("projects enabled plugins dynamically into the extensions tab", () => {
    const sample = OFFICIAL_PLUGIN_CATALOG.slice(0, 2);
    const items = buildDesktopSettingsOutline("extensions", {
      ...desktopNativeFlags,
      enabledPlugins: sample,
    });
    assert.deepEqual(
      items.map((i) => i.id),
      [`sec-ext-${sample[0].id}`, `sec-ext-${sample[1].id}`]
    );
  });

  void it("normalizes legacy 8-tab section deep-links into clean-core tabs", () => {
    assert.equal(normalizeCleanSettingsMenu("private_net", false), "display");
    assert.equal(normalizeCleanSettingsMenu("permissions", false), "security");
    assert.equal(normalizeCleanSettingsMenu("about", false), "account");
    assert.equal(normalizeCleanSettingsMenu("shortcuts", false), "general");
    assert.equal(normalizeCleanSettingsMenu("shortcuts", true), "general");
    assert.equal(normalizeCleanSettingsMenu("extensions", false), "general");
    assert.equal(normalizeCleanSettingsMenu("extensions", true), "extensions");
  });

  void it("returns clean-core disclosure id for private net", () => {
    assert.deepEqual(
      getPrivateNetDisclosureIds({ isWebRuntime: false, agentSupported: true }),
      ["sec-net-connection"]
    );
  });

  void it("matches clean-core outline IDs to SettingsCenterView.tsx anchors", () => {
    const srcPath = path.default.resolve(
      path.default.dirname(fileURLToPath(import.meta.url)),
      "../components/SettingsCenterView.tsx"
    );
    const source = fs.default.readFileSync(srcPath, "utf8");
    for (const menu of CLEAN_CORE_SETTINGS_MENUS) {
      const items = buildDesktopSettingsOutline(menu, desktopNativeFlags);
      for (const item of items) {
        assert.ok(
          source.includes(`id="${item.id}"`),
          `missing anchor id="${item.id}" in SettingsCenterView.tsx for menu ${menu}`
        );
      }
    }
  });

  void it("wires the clean-core #sec-about-app changelog button to open the changelog modal", () => {
    const srcPath = path.default.resolve(
      path.default.dirname(fileURLToPath(import.meta.url)),
      "../components/SettingsCenterView.tsx"
    );
    const source = fs.default.readFileSync(srcPath, "utf8");
    const startIdx = source.indexOf('id="sec-about-app"');
    assert.ok(startIdx >= 0, 'missing id="sec-about-app" in SettingsCenterView.tsx');
    const blockEnd = source.indexOf('activeMenu === "private_net"', startIdx);
    const block = source.slice(startIdx, blockEnd > startIdx ? blockEnd : startIdx + 2500);
    const changelogBtnIdx = block.indexOf('t("app.aboutChangelogHeading")');
    assert.ok(changelogBtnIdx >= 0, "missing changelog button in #sec-about-app");
    const btnSnippet = block.slice(Math.max(0, changelogBtnIdx - 280), changelogBtnIdx + 60);
    assert.ok(
      btnSnippet.includes('onOpenAboutFeedback?.("about", { focusChangelog: true })'),
      "expected #sec-about-app changelog button to open About modal focused on changelog"
    );
    assert.ok(
      !btnSnippet.includes("refreshChangelogs(true)"),
      "expected #sec-about-app changelog button not to only call refreshChangelogs(true)"
    );
  });

  void it("splits mobile hub About & Updates entry from Account profile and hides #sec-about-app on mobile account", () => {
    const srcPath = path.default.resolve(
      path.default.dirname(fileURLToPath(import.meta.url)),
      "../components/SettingsCenterView.tsx"
    );
    const source = fs.default.readFileSync(srcPath, "utf8");

    const entriesStart = source.indexOf("const entries: Array<");
    assert.ok(entriesStart >= 0, "missing mobile entries array in SettingsCenterView.tsx");
    const entriesEnd = source.indexOf("];", entriesStart);
    const entriesBlock = source.slice(entriesStart, entriesEnd > entriesStart ? entriesEnd : entriesStart + 2000);
    assert.ok(
      entriesBlock.includes('key: "about"'),
      'expected mobile entries to use key: "about"'
    );
    assert.ok(
      entriesBlock.includes('isStoreChannel ? t("desk.secAboutApp") : t("mobile.settingsMenuAboutUpdates")'),
      "expected mobile about entry to use settingsMenuAboutUpdates (and desk.secAboutApp in store channel)"
    );
    assert.ok(
      !entriesBlock.includes('key: "account"'),
      'expected mobile entries not to duplicate key: "account"'
    );

    const accountStart = source.indexOf('{activeMenu === "account" && (');
    assert.ok(accountStart >= 0, 'missing activeMenu === "account" block');
    const privateNetStart = source.indexOf('activeMenu === "private_net"', accountStart);
    const accountBlock = source.slice(accountStart, privateNetStart > accountStart ? privateNetStart : accountStart + 25000);
    const aboutIdx = accountBlock.indexOf('id="sec-about-app"');
    assert.ok(aboutIdx >= 0, 'missing #sec-about-app inside desktop activeMenu === "account"');
    const guardSnippet = accountBlock.slice(Math.max(0, aboutIdx - 80), aboutIdx);
    assert.ok(
      guardSnippet.includes("!isMobile && ("),
      'expected #sec-about-app inside activeMenu === "account" to be wrapped in {!isMobile && (...)}'
    );

    const standaloneAboutStart = source.indexOf('{activeMenu === "about" && (');
    assert.ok(standaloneAboutStart >= 0, 'missing standalone activeMenu === "about" block');
    const standaloneAboutBlock = source.slice(standaloneAboutStart, standaloneAboutStart + 4500);
    const mobileChangelogBtnIdx = standaloneAboutBlock.indexOf('t("app.aboutChangelogHeading")');
    assert.ok(mobileChangelogBtnIdx >= 0, "missing changelog button in standalone about block");
    const mobileChangelogSnippet = standaloneAboutBlock.slice(
      Math.max(0, mobileChangelogBtnIdx - 360),
      mobileChangelogBtnIdx + 80
    );
    assert.ok(
      mobileChangelogSnippet.includes("!isStoreChannel && ("),
      "expected standalone mobile about changelog button to be gated by !isStoreChannel"
    );
    assert.ok(
      mobileChangelogSnippet.includes('onOpenAboutFeedback?.("about", { focusChangelog: true })'),
      "expected standalone mobile about changelog button to open About modal focused on changelog"
    );
  });

  void it("renders an always-visible KuKuRemoteService bridge row below winAdminTitle outside unattended-host plugin", () => {
    const srcPath = path.default.resolve(
      path.default.dirname(fileURLToPath(import.meta.url)),
      "../components/SettingsCenterView.tsx"
    );
    const source = fs.default.readFileSync(srcPath, "utf8");
    const helperIdx = source.indexOf("const renderWindowsServiceBridgeRow");
    assert.ok(helperIdx >= 0, "missing renderWindowsServiceBridgeRow helper");
    const helperBlock = source.slice(helperIdx, helperIdx + 2600);
    assert.ok(helperBlock.includes("isWinDesktop || !winPrelogin?.supported"));
    assert.ok(helperBlock.includes('t("kuku.winServiceBridgeTitle")'));
    assert.ok(helperBlock.includes("installWindowsPreloginService()"));
    assert.ok(
      !helperBlock.includes("is_elevated"),
      "expected KuKuRemoteService row not to hide when elevated"
    );
    assert.ok(
      !helperBlock.includes("kuku.unattended-host"),
      "expected KuKuRemoteService row not to depend on kuku.unattended-host"
    );
    assert.ok(
      source.includes("{renderWindowsServiceBridgeRow(true)}"),
      "expected security tab to render KuKuRemoteService row"
    );
    assert.equal(
      source.includes('activeMenu === "permissions"'),
      false,
      "expected unreachable orphan permissions branch to be removed"
    );
    assert.equal(
      source.includes('activeMenu === "shortcuts"'),
      false,
      "expected separate shortcuts branch to be consolidated into general"
    );
    assert.equal(
      source.includes('id="sec-general-data-saver"'),
      false,
      "expected duplicate data-saver card to be removed"
    );
  });
});

void describe("resolveActiveOutlineSection", () => {
  const sections = [
    { id: "a", top: 20 },
    { id: "b", top: 320 },
    { id: "c", top: 760 },
  ];

  void it("returns null for empty sections", () => {
    assert.equal(resolveActiveOutlineSection([], 0, 500, 1000), null);
  });

  void it("picks the active section based on scroll position", () => {
    assert.equal(resolveActiveOutlineSection(sections, 0, 500, 1200, 96), "a");
    assert.equal(resolveActiveOutlineSection(sections, 250, 500, 1200, 96), "b");
    assert.equal(resolveActiveOutlineSection(sections, 680, 500, 1200, 96), "c");
    assert.equal(resolveActiveOutlineSection(sections, 400, 500, 910, 96), "c");
  });
});

void describe("searchSettingsCatalog", () => {
  const flattenLocale = (
    obj: Record<string, unknown>,
    prefix = "",
    out: Record<string, string> = {}
  ): Record<string, string> => {
    for (const [k, v] of Object.entries(obj)) {
      if (!prefix && k === "_meta") continue;
      const next = prefix ? `${prefix}.${k}` : k;
      if (v && typeof v === "object" && !Array.isArray(v)) {
        flattenLocale(v as Record<string, unknown>, next, out);
      } else if (typeof v === "string") {
        out[next] = v;
      }
    }
    return out;
  };
  const zhPath = path.default.resolve(
    path.default.dirname(fileURLToPath(import.meta.url)),
    "../i18n/locales/zh-CN.json"
  );
  const zhFlat = flattenLocale(JSON.parse(fs.default.readFileSync(zhPath, "utf8")));
  const t = (key: string) => zhFlat[key] ?? key;

  void it("finds core settings items with English and escaped CJK queries", () => {
    const lockHits = searchSettingsCatalog("\u5e94\u7528\u9501", desktopNativeFlags, t);
    assert.ok(lockHits.some((r) => r.id === "sec-sec-app-lock"));

    const netHits = searchSettingsCatalog("relay", desktopNativeFlags, t);
    assert.ok(netHits.some((r) => r.id === "sec-net-connection"));

    const totpHits = searchSettingsCatalog("TOTP", desktopNativeFlags, t);
    assert.ok(totpHits.some((r) => r.id === "sec-sec-host-totp"));

    const vddHits = searchSettingsCatalog("\u865a\u62df\u663e\u793a\u5668", desktopNativeFlags, t);
    assert.ok(vddHits.some((r) => r.id === "sec-display-virtual"));

    const nvencHits = searchSettingsCatalog("NVENC", desktopNativeFlags, t);
    assert.ok(nvencHits.some((r) => r.id === "sec-display-codec"));

    const bossHits = searchSettingsCatalog("\u8001\u677f\u952e", desktopNativeFlags, t);
    assert.ok(bossHits.some((r) => r.id === "sec-general-bosskey" && r.menu === "general"));

    const keymapHits = searchSettingsCatalog("macWinKeymapMode", desktopNativeFlags, t);
    assert.ok(keymapHits.some((r) => r.id === "sec-general-shortcuts" && r.menu === "general"));

    const stageHotkeyHits = searchSettingsCatalog("\u821e\u53f0\u70ed\u952e", desktopNativeFlags, t);
    assert.ok(stageHotkeyHits.some((r) => r.id === "sec-shortcuts-custom" && r.menu === "general"));

    const clipFileHits = searchSettingsCatalog("\u526a\u8d34\u677f\u6587\u4ef6", desktopNativeFlags, t);
    assert.ok(clipFileHits.some((r) => r.id === "sec-display-clipboard-audio"));

    const scopeHits = searchSettingsCatalog("\u76ee\u5f55\u8303\u56f4", desktopNativeFlags, t);
    assert.ok(scopeHits.some((r) => r.id === "sec-sec-file-scope"));

    const wolHits = searchSettingsCatalog("WoL", desktopNativeFlags, t);
    assert.ok(wolHits.some((r) => r.id === "sec-sec-remote-power"));
  });

  void it("includes enabled plugins in search results under extensions", () => {
    const termPlugin = OFFICIAL_PLUGIN_CATALOG.find((p) => p.id === "kuku.terminal");
    assert.ok(termPlugin);
    const hits = searchSettingsCatalog(
      "terminal",
      {
        ...desktopNativeFlags,
        enabledPlugins: [termPlugin],
      },
      t
    );
    assert.ok(hits.some((r) => r.id === "sec-ext-kuku.terminal" && r.menu === "extensions"));
  });
});
