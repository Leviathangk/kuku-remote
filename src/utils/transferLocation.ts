import { hasNativeRuntime, isAndroidClient, isIosClient, remoteApi } from "../api/remote";
import type { FileTransferJob } from "../types/remote";
import { transferLocalTarget } from "./transferPaths";

export function getTransferLocation(job: FileTransferJob): string {
  if (!hasNativeRuntime() || window.__KUKU_OHOS__ || isAndroidClient() || isIosClient()) return "";
  return transferLocalTarget(job).directory;
}

export async function revealTransferLocation(job: FileTransferJob): Promise<void> {
  const { directory, file } = transferLocalTarget(job);
  if (!directory) throw new Error("Local directory unavailable");
  await remoteApi.revealLocalPathInFolder(file || directory, !file);
}
