import type { FileTransferJob } from "../types/remote.ts";
import { transferLocalTarget } from "./transferPaths.ts";

function isNativeMobileRuntime(): boolean {
  if (typeof window === "undefined") return false;
  if (window.__KUKU_ANDROID_UI__) return true;
  if (typeof navigator === "undefined") return false;
  const ua = navigator.userAgent || "";
  if (/\bAndroid\b/i.test(ua)) return true;
  if (/iphone|ipad|ipod/i.test(ua)) return true;
  if (/macintosh/i.test(ua) && navigator.maxTouchPoints > 1) return true;
  return /openharmony.*(phone|tablet)|harmonyos.*mobile/i.test(ua);
}

export function canRevealLocalTransferLocation(): boolean {
  if (typeof window === "undefined") return false;
  const hasNative = "__TAURI_INTERNALS__" in window || Boolean(window.__KUKU_OHOS__);
  if (!hasNative) return false;
  if (window.__KUKU_OHOS__) return false;
  return !isNativeMobileRuntime();
}

export function getTransferLocation(job: FileTransferJob): string {
  if (!canRevealLocalTransferLocation()) return "";
  return transferLocalTarget(job).directory;
}

export async function revealTransferLocation(job: FileTransferJob): Promise<void> {
  if (!canRevealLocalTransferLocation()) throw new Error("Local directory unavailable");
  const { directory, file } = transferLocalTarget(job);
  if (!directory) throw new Error("Local directory unavailable");
  const { remoteApi } = await import("../api/remote");
  await remoteApi.revealLocalPathInFolder(file || directory, !file);
}
