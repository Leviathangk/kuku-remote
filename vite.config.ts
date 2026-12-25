import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import { kukuLegacyCssCompatPlugin } from "./scripts/legacyCssCompat";
import { kukuBundledOfficialPluginsPlugin } from "./scripts/bundledOfficialPluginsVite";

const host = process.env.TAURI_DEV_HOST;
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
    const metaPath = fileURLToPath(
      new URL("./src/plugins/.generated-bundled-plugins.json", import.meta.url)
    );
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

function kukuUiEntryManifestPlugin(): Plugin {
  return {
    name: "kuku-ui-entry-manifest",
    generateBundle(_options, bundle) {
      let entryJs = "";
      const entryChunks = new Set<string>();
      const cssSet = new Set<string>();
      for (const [fileName, item] of Object.entries(bundle)) {
        if (item.type === "chunk") {
          if (item.isEntry) {
            entryChunks.add(fileName);
            continue;
          }
          const facade = (item.facadeModuleId || "").replace(/\\/g, "/");
          const modules = (item.moduleIds || []).map((m) => m.replace(/\\/g, "/"));
          if (
            !modules.some((m) => m.endsWith("/src/boot.ts")) &&
            (facade.endsWith("/src/main.tsx") || modules.some((m) => m.endsWith("/src/main.tsx")))
          ) {
            entryJs = fileName;
          }
        } else if (
          item.type === "asset" &&
          fileName.startsWith("assets/") &&
          fileName.endsWith(".css")
        ) {
          cssSet.add(fileName);
        }
      }
      if (!entryJs || entryChunks.has(entryJs)) {
        this.error(
          `kuku-ui-entry-manifest: failed to locate non-entry /src/main.tsx chunk (resolved=${entryJs || "<empty>"})`
        );
      }
      this.emitFile({
        type: "asset",
        fileName: "kuku-ui-entry.json",
        source: JSON.stringify(
          {
            entryJs,
            cssFiles: Array.from(cssSet),
          },
          null,
          2
        ),
      });
    },
  };
}

export default defineConfig(async () => ({
  base: "./",
  define: {
    __KUKU_CLOUD_ENABLED__: JSON.stringify(cloudEnabled),
    __KUKU_BUNDLE_PROFILE__: JSON.stringify(bundleProfile),
    __KUKU_STORE_CHANNEL__: JSON.stringify(isStoreChannel),
    __KUKU_WEB_CONTROLLER__: JSON.stringify(false),
    __KUKU_BUNDLED_PLUGIN_IDS__: JSON.stringify(bundledPluginIds),
  },
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  plugins: [
    react(),
    tailwindcss(),
    kukuLegacyCssCompatPlugin(),
    kukuUiEntryManifestPlugin(),
    kukuBundledOfficialPluginsPlugin({
      rootDir: fileURLToPath(new URL(".", import.meta.url)),
      profile: bundleProfile,
    }),
  ],
  clearScreen: false,
  build: {
    target: ["es2020", "safari14", "chrome87"],
    cssTarget: ["safari14", "chrome87"],
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("node_modules/react-dom") || id.includes("node_modules/react/")) {
            return "vendor-react";
          }
          if (id.includes("node_modules/@tauri-apps/")) {
            return "vendor-tauri";
          }
          // A shared control may be used by both a dialog and the workspace.
          // Avoid assigning UI primitives to the first feature that imports them.
          if (
            id.includes("/src/components/ui/") ||
            id.includes("/src/lib/utils") ||
            id.includes("/src/components/ErrorBoundary") ||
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
  server: {
    port: 1422,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1423,
        }
      : undefined,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
}));
