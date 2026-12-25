import { createHotUiWatchdog } from "./utils/hotUiWatchdog";

declare global {
  interface Window {
    __KUKU_ACTIVE_HOT_UI_VERSION__?: string;
    __KUKU_ACTIVE_HOT_UI_BASE_URL__?: string;
    __KUKU_HOT_UI_CONFIRMED__?: boolean;
    __KUKU_HOT_UI_FATAL__?: boolean;
    __KUKU_HOT_UI_BOOT_STARTED__?: boolean;
    __KUKU_CLEAR_HOT_UI_WATCHDOG__?: () => void;
  }
}

async function bootstrapKuKuRemote(): Promise<void> {
  if (typeof window !== "undefined") {
    if (window.__KUKU_HOT_UI_BOOT_STARTED__) {
      console.warn(
        "[kuku-remote] boot.ts re-entered during active bootstrap; falling back to ./main"
      );
      await import("./main");
      return;
    }
    window.__KUKU_HOT_UI_BOOT_STARTED__ = true;
  }

  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
    await import("./main");
    return;
  }

  if (import.meta.env.DEV) {
    await import("./main");
    return;
  }

  try {
    const { getHotUiBootDescriptor, reportHotUiBootFailure } = await import(
      "./api/hotUiBoot"
    );
    const desc = await getHotUiBootDescriptor();
    if (desc.active && desc.baseUrl && desc.entryJs) {
      const base = desc.baseUrl.replace(/\/$/, "");
      window.__KUKU_ACTIVE_HOT_UI_VERSION__ = desc.version;
      window.__KUKU_ACTIVE_HOT_UI_BASE_URL__ = `${base}/`;
      window.__KUKU_HOT_UI_CONFIRMED__ = false;

      for (const cssRel of desc.cssFiles || []) {
        const href = `${base}/${cssRel.replace(/^\//, "")}`;
        const link = document.createElement("link");
        link.rel = "stylesheet";
        link.crossOrigin = "anonymous";
        link.href = href;
        link.dataset.kukuHotUi = desc.version;
        document.head.appendChild(link);
      }

      window.__KUKU_CLEAR_HOT_UI_WATCHDOG__?.();
      const watchdog = createHotUiWatchdog({
        isConfirmed: () => Boolean(window.__KUKU_HOT_UI_CONFIRMED__),
        onTimeout: (reason) => {
          void reportHotUiBootFailure(desc.version, reason).finally(() => {
            window.location.reload();
          });
        },
      });
      window.__KUKU_CLEAR_HOT_UI_WATCHDOG__ = watchdog.clear;

      try {
        const entryUrl = `${base}/${desc.entryJs.replace(/^\//, "")}`;
        await import(/* @vite-ignore */ entryUrl);
        return;
      } catch (hotErr) {
        watchdog.clear();
        document
          .querySelectorAll("link[data-kuku-hot-ui]")
          .forEach((el) => el.parentNode?.removeChild(el));
        window.__KUKU_ACTIVE_HOT_UI_VERSION__ = undefined;
        window.__KUKU_ACTIVE_HOT_UI_BASE_URL__ = undefined;
        await reportHotUiBootFailure(desc.version, String(hotErr));
      }
    }
  } catch {
    // Non-Tauri browser preview or unavailable IPC — load built-in bundle directly
  }

  await import("./main");
}

void bootstrapKuKuRemote();
