import type { FileTransferJob, LocalDropExpandedFile } from "../types/remote.ts";
import { makeTransferId, type FileTransferTaskSpec } from "./fileTransferStore.ts";

interface FolderUpload {
  hostId: string;
  hostName?: string;
  targetId: string;
  folderName: string;
  folderPath: string;
  destDir: string;
}

/** Keep empty directories and files in the same independently controllable upload. */
export function buildFolderUploadTasks(
  { destDir, ...source }: FolderUpload,
  entries: readonly LocalDropExpandedFile[]
): FileTransferTaskSpec[] {
  const folderId = makeTransferId("folder");
  const base = destDir.replace(/[/\\]+$/, "");
  return entries.map((entry) => {
    const relativePath = entry.relativePath.replace(/\\/g, "/");
    const common = { ...source, folderId, localPath: entry.localPath, batchDestDir: destDir };
    if (entry.isDir) {
      return { ...common, kind: "create_remote_dir", remoteDir: base + "/" + relativePath };
    }
    const separator = relativePath.lastIndexOf("/");
    return {
      ...common,
      kind: "upload_local",
      fileName: entry.fileName,
      sizeBytes: entry.sizeBytes,
      destDir: separator > 0 ? base + "/" + relativePath.slice(0, separator) : destDir,
    };
  });
}

function absolutePath(path?: string): string {
  if (!path || path === "/@drives" || path.includes("\0")) return "";
  if (path.startsWith("/") || /^[A-Za-z]:[/\\]/.test(path) || path.startsWith("\\\\")) return path;
  return "";
}

function parentDirectory(path: string): string {
  const windows = !path.startsWith("/");
  const end = windows ? path.replace(/[/\\]+$/, "") : path.replace(/\/+$/, "");
  const last = Math.max(end.lastIndexOf("/"), windows ? end.lastIndexOf("\\") : -1);
  if (last < 0) return path;
  // Keep the root separator, including for a drive or a verbatim Windows path.
  const root = last === 0 || (windows && end[last - 1] === ":");
  return end.slice(0, root ? last + 1 : last);
}

/** Never infer the local path from the current panes or a remote file name. */
export function transferLocalTarget(job: FileTransferJob) {
  if (job.direction === "upload") {
    const file = absolutePath(job.localPath ?? job.fromPath);
    return { file, directory: parentDirectory(file) };
  }
  const file = job.status === "done" ? absolutePath(job.localPath ?? job.detail) : "";
  return { file, directory: file ? parentDirectory(file) : absolutePath(job.toPath) };
}
