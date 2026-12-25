import tailwindcss from "@tailwindcss/vite";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import { kukuLegacyCssCompatPlugin } from "./scripts/legacyCssCompat";
import { kukuBundledOfficialPluginsPlugin } from "./scripts/bundledOfficialPluginsVite";

const HERE_DIR = path.dirname(fileURLToPath(import.meta.url));
const VERSION_PATH = [
  path.join(HERE_DIR, "VERSION"),
  path.join(path.resolve(HERE_DIR, ".."), "VERSION"),
].find((cand) => fs.existsSync(cand));
const VERSION_RAW = VERSION_PATH
  ? fs.readFileSync(VERSION_PATH, "utf8").trim()
  : "0.1.8.0057";
const rawCloudFlag = process.env.KUKU_ENABLE_CLOUD ?? process.env.VITE_KUKU_CLOUD ?? "1";
const cloudEnabled = rawCloudFlag !== "0" && rawCloudFlag.toLowerCase() !== "false";
const rawBundleProfile = (process.env.KUKU_BUNDLE_PROFILE ?? "minimal").trim().toLowerCase();
const bundleProfile =
  rawBundleProfile === "store" || rawBundleProfile === "offline-full"
    ? rawBundleProfile
    : "minimal";
const isStoreChannel = bundleProfile === "store";

function readBundledPluginIds(profile: string): string[] | null {
  try {
    const metaPath = path.join(HERE_DIR, "src", "plugins", ".generated-bundled-plugins.json");
    if (!fs.existsSync(metaPath)) return null;
    const doc = JSON.parse(fs.readFileSync(metaPath, "utf8")) as {
      profile?: string;
      bundledIds?: unknown;
    };
    if (doc.profile === profile && Array.isArray(doc.bundledIds)) {
      return doc.bundledIds.filter((id): id is string => typeof id === "string");
    }
  } catch {
    // Fallback to static profile catalog when generated metadata is absent.
  }
  return null;
}

const bundledPluginIds = readBundledPluginIds(bundleProfile);

function kukuWebRemotePlugin(): Plugin {
  return {
    name: "kuku-web-remote-meta",
    transformIndexHtml(html) {
      return html
        .replace(
          "<title>KuKu Remote</title>",
          `<title>KuKu 远程网页版 — 免安装端到端加密远控工作台</title>\n` +
            `    <meta name="description" content="KuKu 远程网页版纯主控端（web-remote.kukuvm.com）：登录状态与设置 100% 存储在浏览器本地，全链路 X25519 + ChaCha20-Poly1305 端到端加密，支持 60-144FPS WebCodecs 硬解画面、零 SSH 远程终端与文件传输。" />\n` +
            `    <meta name="theme-color" content="#0b0f17" />\n` +
            `    <link rel="manifest" href="/manifest.webmanifest" />`
        )
        .replace('src="/src/boot.ts"', 'src="/src/main.tsx"');
    },
    generateBundle() {
      this.emitFile({
        type: "asset",
        fileName: "version.json",
        source: JSON.stringify(
          {
            product: "kuku-remote-web-controller",
            domain: "web-remote.kukuvm.com",
            version: VERSION_RAW,
            built_at: new Date().toISOString(),
            local_state_only: true,
            supports_agent_target: false,
            supports_cloud: cloudEnabled,
          },
          null,
          2
        ),
      });
    },
  };
}

export default defineConfig({
  base: "/",
  define: {
    __KUKU_CLOUD_ENABLED__: JSON.stringify(cloudEnabled),
    __KUKU_WEB_BUILD_VERSION__: JSON.stringify(VERSION_RAW),
    __KUKU_BUNDLE_PROFILE__: JSON.stringify(bundleProfile),
    __KUKU_STORE_CHANNEL__: JSON.stringify(isStoreChannel),
    __KUKU_WEB_CONTROLLER__: JSON.stringify(true),
    __KUKU_BUNDLED_PLUGIN_IDS__: JSON.stringify(bundledPluginIds),
  },
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  plugins: [
    react(),
    tailwindcss(),
    kukuLegacyCssCompatPlugin(),
    kukuWebRemotePlugin(),
    kukuBundledOfficialPluginsPlugin({
      rootDir: HERE_DIR,
      profile: bundleProfile,
    }),
  ],
  clearScreen: false,
  worker: {
    format: "es",
  },
  build: {
    outDir: "dist-web",
    emptyOutDir: true,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("node_modules/react-dom") || id.includes("node_modules/react/")) {
            return "vendor-react";
          }
          // A shared control may be used by both a dialog and the workspace.
          // Avoid assigning UI primitives to the first feature that imports them.
          if (
            id.includes("/src/components/ui/") ||
            id.includes("/src/lib/utils") ||
            id.includes("/src/components/stagePanelKeys") ||
            id.includes("/src/components/DecisionDialog") ||
            id.includes("/src/components/KrSelect") ||
            id.includes("/src/components/Icons") ||
            id.includes("/src/utils/secondDisplayEligibility") ||
            id.includes("node_modules/lucide-react/") ||
            id.includes("node_modules/radix-ui/") ||
            id.includes("node_modules/@radix-ui/") ||
            id.includes("node_modules/class-variance-authority/") ||
            id.includes("node_modules/cn/")
          ) {
            return "ui-primitives";
          }
          const normalizedId = id.replace(/\\/g, "/");
          const localeMatch = normalizedId.match(/\/src\/i18n\/locales\/([^/]+)\.json$/);
          if (localeMatch) {
            return `i18n-locale-${localeMatch[1]}`;
          }
          if (normalizedId.includes("/src/i18n/")) {
            return "i18n-catalog";
          }
          if (id.includes("/src/web-runtime/")) {
            return "web-runtime";
          }
          if (id.includes("/src/plugins/PluginCenterView")) {
            return "remote-plugins-ui";
          }
          if (
            id.includes("/src/components/SettingsCenterView") ||
            id.includes("/src/components/AboutAndFeedbackModal") ||
            id.includes("/src/components/CrashReportDialog")
          ) {
            return "remote-modals";
          }
          if (id.includes("/src/components/RemoteTerminalView")) {
            return "remote-workspace";
          }
          if (
            id.includes("/src/components/TouchKeymapOverlay") ||
            id.includes("/src/components/TouchKeymapEditor") ||
            id.includes("/src/components/TouchKeymapPlanDrawer")
          ) {
            return "remote-touch-keymap";
          }
          if (
            id.includes("/src/components/MobileControlCenter") ||
            id.includes("/src/components/MobileKeyboardDock") ||
            id.includes("/src/components/MobileGestureGuide") ||
            id.includes("/src/components/TouchVirtualMouseOverlay")
          ) {
            return "remote-mobile-hud";
          }
          if (id.includes("/src/utils/") || id.includes("/src/api/")) {
            return "remote-utils";
          }
        },
      },
    },
  },
});
