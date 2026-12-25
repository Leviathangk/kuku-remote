import { invoke } from "@tauri-apps/api/core";
import type { HotUiBootDescriptor } from "../types/remote";

export function getHotUiBootDescriptor(): Promise<HotUiBootDescriptor> {
  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
    return Promise.resolve({ active: false } as unknown as HotUiBootDescriptor);
  }
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
    return Promise.resolve({ active: false } as unknown as HotUiBootDescriptor);
  }
  return invoke<HotUiBootDescriptor>("get_hot_ui_boot_descriptor");
}

export function reportHotUiBootFailure(version: string, reason: string): Promise<void> {
  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
    return Promise.resolve();
  }
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
    return Promise.resolve();
  }
  return invoke<void>("report_hot_ui_boot_failure", { version, reason });
}
