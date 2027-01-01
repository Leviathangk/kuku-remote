import { useSyncExternalStore } from "react";
import type {
  FileTransferConflictPolicy,
  FileTransferJob,
  FileTransferSkippedReason,
  RemoteInstallOutcome,
} from "../types/remote.ts";

export interface RemoteFileTransferProgressPayload {
  transfer_id?: string;
  transferId?: string;
  host_id?: string;
  hostId?: string;
  direction?: string;
  phase?: string;
  transferred_bytes?: number;
  transferredBytes?: number;
  total_bytes?: number;
  totalBytes?: number;
  folder_files?: string[];
  folderFiles?: string[];
  folder_done?: number;
  folderDone?: number;
  active?: boolean;
}

export interface FileTransferTaskMeta {
  batchId?: string;
  batchLabel?: string;
  folderId?: string;
  folderName?: string;
  folderPath?: string;
  hostName?: string;
  conflictPolicy?: FileTransferConflictPolicy;
  skippedReason?: FileTransferSkippedReason;
}

export type FileTransferTaskSpec = (
  | {
      kind: "create_remote_dir";
      hostId: string;
      targetId: string;
      remoteDir: string;
      localPath?: string;
      batchDestDir: string;
    }
  | {
      kind: "upload_local";
      hostId: string;
      targetId: string;
      localPath: string;
      staged?: boolean;
      fileName: string;
      sizeBytes: number;
      destDir: string;
      batchDestDir: string;
    }
  | {
      kind: "upload_web_file";
      hostId: string;
      targetId: string;
      file: File;
      fileName: string;
      sizeBytes: number;
      destDir: string | null;
      batchDestDir: string | null;
    }
  | {
      kind: "download_file";
      hostId: string;
      targetId: string;
      remotePath: string;
      fileName: string;
      sizeBytes: number;
      localDest: string;
    }
  | {
      kind: "download_dir";
      hostId: string;
      targetId: string;
      remotePath: string;
      fileName: string;
      sizeBytes: number;
      localDest: string;
    }
) &
  FileTransferTaskMeta;

export type EnqueueTransferInput = FileTransferTaskSpec;

export interface EnqueueTransferBatchOptions {
  batchId?: string;
  batchLabel?: string;
  hostName?: string;
  conflictPolicy?: FileTransferConflictPolicy;
}

export interface BatchTransferSummary {
  batchId: string;
  batchLabel: string;
  totalJobs: number;
  doneJobs: number;
  skippedJobs: number;
  failedJobs: number;
  cancelledJobs: number;
  activeJobs: number;
  hostCount: number;
  totalBytes: number;
  transferredBytes: number;
  percent: number;
  allFinished: boolean;
}

export interface FileTransferRunnerHooks {
  createRemoteDir: (hostId: string, targetId: string, remoteDir: string) => Promise<void>;
  listRemoteFiles?: (
    hostId: string,
    targetId: string,
    path: string | null
  ) => Promise<{ entries: Array<{ name: string; is_dir?: boolean }> }>;
  pushLocalFile: (
    hostId: string,
    targetId: string,
    localPath: string,
    destDir: string | null,
    transferId: string
  ) => Promise<RemoteInstallOutcome>;
  pullRemoteFile: (
    hostId: string,
    targetId: string,
    remotePath: string,
    localDest: string,
    transferId: string
  ) => Promise<RemoteInstallOutcome>;
  pullRemoteDir: (
    targetId: string,
    remotePaths: string[],
    localDest: string,
    hostId: string,
    transferId: string
  ) => Promise<{ stagedPaths: string[]; totalBytes: number; seq: number }>;
  stageLocalFile?: (file: File, checkpoint?: () => Promise<void>) => Promise<string>;
  discardStagedFile?: (path: string) => Promise<void>;
  controlFileTransfer?: (
    transferId: string,
    action: "pause" | "resume" | "cancel"
  ) => Promise<"paused" | "running" | "cancelled" | "finished" | "not_found" | "unsupported">;
  fileTransferCapabilities?: (hostId: string) => Promise<{ cancelUpload: boolean }>;
  waitForHostReconnect?: (hostId: string, signal?: AbortSignal) => Promise<boolean>;
  onBatchFinished?: (info: {
    side: "local" | "remote";
    hostId: string;
    targetId: string;
    destDir: string | null;
    batchId?: string;
  }) => void;
  onToast?: (message: string) => void;
  formatUploadDoneToast?: (detail: string) => string;
  formatDownloadDoneToast?: (detail: string) => string;
  localizeError?: (err: unknown) => string;
}

export type FileTransferJobAction = "pause" | "resume" | "cancel" | "retry" | "remove";

interface NativeTransfer {
  id: string;
  control: FileTransferRunnerHooks["controlFileTransfer"];
  paused: boolean;
  pending?: Promise<void>;
}

interface InternalQueuedTask {
  spec: FileTransferTaskSpec;
  job: FileTransferJob;
  trackerId: number;
  priority?: boolean;
  started?: boolean;
  pausedAt?: number;
  stagingMs?: number;
  transport?: NativeTransfer;
  wake?: () => void;
  stopReconnect?: () => void;
  stopRetry?: boolean;
}

interface BatchCompletionTracker {
  side: "local" | "remote";
  hostId: string;
  targetId: string;
  destDir: string | null;
  batchId?: string;
  remaining: number;
}

export const MAX_CONCURRENT_HOSTS = 3;
const MAX_RETAINED_FINISHED_JOBS = 200;
const MAX_TRANSIENT_RETRIES = 2;
// A paused native operation retains its open file and its slot in the per-direction table.
const MAX_OPEN_TRANSFERS_PER_DIRECTION = 8;

let jobsSnapshot: FileTransferJob[] = [];
const jobListeners = new Set<() => void>();

let rememberedLocalPath: string | null = null;
let rememberedLocalHistory: string[] = [];
const rememberedRemotePathByTarget = new Map<string, string>();
const rememberedRemoteHistoryByTarget = new Map<string, string[]>();

const activeTasks = new Map<string, InternalQueuedTask>();
const runningHosts = new Map<string, InternalQueuedTask>();
const activeTrackers = new Map<number, BatchCompletionTracker>();
const taskSpecByJobId = new Map<string, FileTransferTaskSpec>();
const cancelledBatchIds = new Set<string>();
const batchDispatches = new Map<string, () => void>();
const batchHostCleanups = new Map<string, Map<string, () => void>>();
let nextTrackerSeq = 1;
let latestHooks: FileTransferRunnerHooks | null = null;

type UnlistenFn = () => void;
type ProgressListenFn = (
  event: string,
  handler: (ev: { payload: RemoteFileTransferProgressPayload }) => void
) => Promise<UnlistenFn>;

let progressListenerSetupStarted = false;
let progressUnlistenFn: UnlistenFn | null = null;

function isTerminalStatus(status: FileTransferJob["status"]): boolean {
  return status === "done" || status === "error" || status === "cancelled";
}

function isActiveStatus(status: FileTransferJob["status"]): boolean {
  return !isTerminalStatus(status);
}

/** Hosts that still need their connection when the last desktop view closes. */
export function activeFileTransferHostIds(
  jobs: readonly Pick<FileTransferJob, "hostId" | "status">[],
  browsingHostId?: string | null
): string[] {
  const hostIds = new Set<string>();
  if (browsingHostId) hostIds.add(browsingHostId);
  for (const job of jobs) {
    if (job.hostId && isActiveStatus(job.status)) hostIds.add(job.hostId);
  }
  return [...hostIds].sort();
}

function notifyJobListeners(): void {
  for (const fn of jobListeners) {
    fn();
  }
}

function pruneOrphanedSpecs(retained: FileTransferJob[]): void {
  if (taskSpecByJobId.size === 0) return;
  const liveIds = new Set(retained.map((j) => j.id));
  for (const id of Array.from(taskSpecByJobId.keys())) {
    if (!liveIds.has(id)) {
      taskSpecByJobId.delete(id);
    }
  }
}

function updateJobs(updater: (prev: FileTransferJob[]) => FileTransferJob[]): void {
  const next = updater(jobsSnapshot);
  if (next === jobsSnapshot) return;
  jobsSnapshot = trimFinishedJobs(next);
  pruneOrphanedSpecs(jobsSnapshot);
  notifyJobListeners();
}

function trimFinishedJobs(list: FileTransferJob[]): FileTransferJob[] {
  if (list.length <= MAX_RETAINED_FINISHED_JOBS) return list;
  // Keep a retained folder or multi-host batch whole, including its completed children.
  const retainedGroups = new Set<string>();
  let finished = 0;
  const retained = list.filter((job) => {
    if (isTerminalStatus(job.status)) {
      if (finished >= MAX_RETAINED_FINISHED_JOBS) return false;
      finished += 1;
    }
    const group = job.batchId ?? job.folderId;
    if (group) retainedGroups.add(group);
    return true;
  });
  if (retained.length === list.length || !retainedGroups.size) return retained;
  const ids = new Set(retained.map((job) => job.id));
  return list.filter((job) => ids.has(job.id) || retainedGroups.has(job.batchId ?? job.folderId ?? ""));
}

function patchJob(task: InternalQueuedTask, patch: Partial<FileTransferJob>): void {
  task.job = { ...task.job, ...patch };
  if (task.spec.kind === "create_remote_dir" && !task.spec.folderId) return;
  const next = jobsSnapshot.map((job) => job.id === task.job.id ? task.job : job);
  if (isTerminalStatus(task.job.status)) {
    if (task.job.status === "done") taskSpecByJobId.delete(task.job.id);
    updateJobs(() => next);
  } else {
    jobsSnapshot = next;
    notifyJobListeners();
  }
}

export function makeTransferId(prefix: string): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `${prefix}-${crypto.randomUUID()}`;
  }
  return `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
}

function maybeRunHostCleanups(hostId: string): void {
  const cleanups = batchHostCleanups.get(hostId);
  if (!cleanups) return;
  for (const task of activeTasks.values()) {
    if (task.spec.hostId === hostId) return;
  }
  batchHostCleanups.delete(hostId);
  for (const cleanup of cleanups.values()) {
    try {
      cleanup();
    } catch {
      // A disconnected ephemeral host may already have been removed.
    }
  }
}

/** A temporary connection can be shared by another group, including paused transfers. */
export function registerBatchHostCleanup(
  batchId: string,
  hostId: string,
  cleanup: () => void
): void {
  const cleanups = batchHostCleanups.get(hostId) ?? new Map<string, () => void>();
  cleanups.set(batchId, cleanup);
  batchHostCleanups.set(hostId, cleanups);
  maybeRunHostCleanups(hostId);
}

/**
 * Resolves a non-conflicting `"name (1).ext"` file name and matching `"name (1)"` folder name
 * against an existing directory listing (case-insensitive).
 */
export function resolveUniqueConflictName(
  fileName: string,
  existingNames: Iterable<string>
): { uniqueFileName: string; uniqueSubDirName: string } {
  const taken = new Set<string>();
  for (const name of existingNames) {
    taken.add(name.toLowerCase());
  }
  const dotIdx = fileName.lastIndexOf(".");
  const stem = dotIdx > 0 ? fileName.slice(0, dotIdx) : fileName;
  const ext = dotIdx > 0 ? fileName.slice(dotIdx) : "";
  let n = 1;
  for (;;) {
    const candFile = `${stem} (${n})${ext}`;
    const candDir = `${stem} (${n})`;
    if (!taken.has(candFile.toLowerCase()) && !taken.has(candDir.toLowerCase())) {
      return { uniqueFileName: candFile, uniqueSubDirName: candDir };
    }
    n += 1;
  }
}

/**
 * Returns `true` when an error indicates a dropped/stale transport connection that may recover
 * after KRP reconnects.
 */
export function isTransientTransferConnectionError(err: unknown): boolean {
  const msg = String(err ?? "").toLowerCase();
  if (msg.includes("cleanup_failed") || msg.includes("upload_commit") || msg.includes("download_commit")) {
    return false;
  }
  return (
    msg.includes("closed") ||
    msg.includes("disconnected") ||
    msg.includes("not connected") ||
    msg.includes("timed out") ||
    msg.includes("timeout") ||
    msg.includes("broken pipe") ||
    msg.includes("connection reset") ||
    msg.includes("connection aborted") ||
    msg.includes("unknown_upload") ||
    msg.includes("upload session not found") ||
    msg.includes("early eof") ||
    msg.includes("remote peer disconnected")
  );
}

/**
 * Applies an incoming `"remote-file-transfer-progress"` payload to the matching queued/running
 * file transfer job, updating transferred bytes, percentage, phase, and live speed.
 */
export function applyFileTransferProgressPayload(
  payload: RemoteFileTransferProgressPayload | null | undefined
): void {
  if (!payload) return;
  const tid = (payload.transfer_id ?? payload.transferId ?? "").trim();
  if (!tid) return;

  const doneRaw = Math.max(
    0,
    Number(payload.transferred_bytes ?? payload.transferredBytes ?? 0) || 0
  );
  const totalRaw = Math.max(
    0,
    Number(payload.total_bytes ?? payload.totalBytes ?? 0) || 0
  );
  const nextPhase =
    payload.phase === "preparing"
      ? "preparing"
      : payload.phase === "transferring"
        ? "transferring"
        : undefined;

  let changed = false;
  const next = jobsSnapshot.map((job) => {
    if (job.transferId !== tid) return job;
    const task = activeTasks.get(job.id);
    if (!task || !task.transport || task.transport.id !== tid) return job;
    const folderFiles = payload.folder_files ?? payload.folderFiles ?? job.folderFiles;
    const completed = payload.folder_done ?? payload.folderDone;
    const folderDone = completed == null ? job.folderDone : Math.max(completed, job.folderDone ?? 0);
    const effectiveTotal = Math.max(job.sizeBytes || 0, job.totalBytes ?? 0, totalRaw);
    const done = Math.max(job.transferredBytes ?? 0, doneRaw);
    const effectiveDone =
      effectiveTotal > 0 ? Math.min(effectiveTotal, done) : done;
    const nextPercent =
      effectiveTotal > 0
        ? Math.min(100, Math.max(0, Math.round((effectiveDone / effectiveTotal) * 100)))
        : 0;
    const elapsedMs =
      job.startedAtMs && job.startedAtMs > 0
        ? Math.max(1, performance.now() - job.startedAtMs)
        : 0;
    const nextSpeed =
      !task.transport.paused && effectiveDone > 0 && elapsedMs >= 150
        ? Math.round((effectiveDone * 1000) / elapsedMs)
        : job.speedBps;
    const resolvedPhase = nextPhase ?? job.phase ?? "transferring";
    if (
      (job.transferredBytes ?? 0) === effectiveDone &&
      (job.totalBytes ?? 0) === effectiveTotal &&
      (job.percent ?? 0) === nextPercent &&
      job.phase === resolvedPhase &&
      job.speedBps === nextSpeed &&
      job.folderFiles === folderFiles &&
      job.folderDone === folderDone
    ) {
      return job;
    }
    changed = true;
    task.job = {
      ...job,
      folderFiles,
      folderDone,
      transferredBytes: effectiveDone,
      totalBytes: effectiveTotal,
      percent: nextPercent,
      phase: resolvedPhase,
      speedBps: nextSpeed,
    };
    return task.job;
  });
  if (changed) {
    jobsSnapshot = next;
    notifyJobListeners();
  }
}

/**
 * Registers the global `"remote-file-transfer-progress"` listener once per process so background
 * transfers continue updating percentages and speeds even when `TransferToolsView` unmounts.
 */
export function ensureFileTransferProgressListener(listenFn: ProgressListenFn): void {
  if (progressListenerSetupStarted) return;
  progressListenerSetupStarted = true;
  void listenFn("remote-file-transfer-progress", (ev) => {
    applyFileTransferProgressPayload(ev?.payload);
  })
    .then((unlisten) => {
      progressUnlistenFn = unlisten;
    })
    .catch(() => {
      progressListenerSetupStarted = false;
    });
}

export function setRememberedLocalDir(path: string | null, history?: string[]): void {
  rememberedLocalPath = path;
  if (history) {
    rememberedLocalHistory = [...history];
  }
}

export function getRememberedLocalDir(): string | null {
  return rememberedLocalPath;
}

export function getRememberedLocalHistory(): string[] {
  return [...rememberedLocalHistory];
}

export function setRememberedRemoteDir(
  targetKey: string,
  path: string | null,
  history?: string[]
): void {
  if (!targetKey) return;
  if (path) {
    rememberedRemotePathByTarget.set(targetKey, path);
  } else {
    rememberedRemotePathByTarget.delete(targetKey);
  }
  if (history) {
    rememberedRemoteHistoryByTarget.set(targetKey, [...history]);
  }
}

export function getRememberedRemoteDir(targetKey: string | null | undefined): string | null {
  if (!targetKey) return null;
  return rememberedRemotePathByTarget.get(targetKey) ?? null;
}

export function getRememberedRemoteHistory(targetKey: string | null | undefined): string[] {
  if (!targetKey) return [];
  return [...(rememberedRemoteHistoryByTarget.get(targetKey) ?? [])];
}

export function clearFinishedFileTransferJobs(): void {
  updateJobs((prev) => prev.filter((j) => isActiveStatus(j.status)));
}

export function getFileTransferJobsSnapshot(): FileTransferJob[] {
  return jobsSnapshot;
}

function subscribeFileTransferJobs(listener: () => void): () => void {
  jobListeners.add(listener);
  return () => {
    jobListeners.delete(listener);
  };
}

export function useFileTransferJobs(): FileTransferJob[] {
  return useSyncExternalStore(
    subscribeFileTransferJobs,
    getFileTransferJobsSnapshot,
    getFileTransferJobsSnapshot
  );
}

export function usePendingBatchDispatches(batchId?: string): number {
  return useSyncExternalStore(
    subscribeFileTransferJobs,
    () => batchId ? Number(batchDispatches.has(batchId)) : batchDispatches.size,
    () => 0
  );
}

/**
 * Aggregates progress across all jobs sharing `batchId` (spanning one or multiple hosts).
 */
export function getBatchTransferSummary(
  batchId: string,
  jobs: readonly FileTransferJob[] = jobsSnapshot
): BatchTransferSummary | null {
  const matched = jobs.filter((j) => j.batchId === batchId);
  return matched.length ? summarizeTransferJobs(matched) : null;
}

export function summarizeTransferJobs(matched: readonly FileTransferJob[]): BatchTransferSummary {
  const batchId = matched[0]?.batchId ?? "";
  let doneJobs = 0;
  let skippedJobs = 0;
  let failedJobs = 0;
  let cancelledJobs = 0;
  let activeJobs = 0;
  let totalBytes = 0;
  let transferredBytes = 0;
  const hostSet = new Set<string>();
  let batchLabel = "";

  for (const job of matched) {
    if (!batchLabel && job.batchLabel) batchLabel = job.batchLabel;
    if (job.hostId) hostSet.add(job.hostId);
    const jobTotal = Math.max(0, job.totalBytes ?? job.sizeBytes ?? 0);
    totalBytes += jobTotal;

    if (job.status === "done") {
      doneJobs += 1;
      if (job.skippedReason) skippedJobs += 1;
      transferredBytes += jobTotal;
    } else if (job.status === "error") {
      failedJobs += 1;
    } else if (job.status === "cancelled") {
      cancelledJobs += 1;
    } else {
      activeJobs += 1;
      transferredBytes += Math.min(jobTotal, Math.max(0, job.transferredBytes ?? 0));
    }
  }

  const percent =
    totalBytes > 0
      ? Math.min(100, Math.max(0, Math.round((transferredBytes / totalBytes) * 100)))
      : matched.length > 0
        ? Math.round(((doneJobs + failedJobs + cancelledJobs) / matched.length) * 100)
        : 0;

  return {
    batchId,
    batchLabel,
    totalJobs: matched.length,
    doneJobs,
    skippedJobs,
    failedJobs,
    cancelledJobs,
    activeJobs,
    hostCount: hostSet.size,
    totalBytes,
    transferredBytes,
    percent,
    allFinished: activeJobs === 0,
  };
}

const CANCELLED = "file_transfer_cancelled";

function releaseHost(task: InternalQueuedTask): void {
  const { hostId } = task.spec;
  // A paused transfer may settle after another operation has acquired the host.
  if (runningHosts.get(hostId) === task) runningHosts.delete(hostId);
}

function suspendTask(task: InternalQueuedTask): void {
  task.pausedAt ??= performance.now();
  patchJob(task, { status: "paused", speedBps: undefined });
  releaseHost(task);
  scheduleHostWorkers();
}

/** Staging and reconnect waits have no native transfer handle. Stop at a safe boundary. */
async function checkpoint(task: InternalQueuedTask): Promise<void> {
  while (task.job.status !== "running" && task.job.status !== "reconnecting") {
    if (task.job.status === "cancelling") throw CANCELLED;
    if (task.job.status === "pausing") suspendTask(task);
    await new Promise<void>((resolve) => { task.wake = resolve; });
  }
}

function wakeTask(task: InternalQueuedTask): void {
  const wake = task.wake;
  task.wake = undefined;
  wake?.();
}

async function runWithTransientReconnectRetry<T>(
  task: InternalQueuedTask,
  hooks: FileTransferRunnerHooks,
  op: () => Promise<T>
): Promise<T> {
  for (let attempt = 0; ; attempt += 1) {
    if (task.job.status !== "running") await checkpoint(task);
    try {
      return await op();
    } catch (err) {
      if (task.job.status === "cancelling") {
        if (isTransientTransferConnectionError(err)) throw CANCELLED;
        throw err;
      }
      if (
        task.stopRetry ||
        attempt >= MAX_TRANSIENT_RETRIES ||
        !isTransientTransferConnectionError(err) ||
        !hooks.waitForHostReconnect
      ) throw err;

      // The original RPC may fail while parked. Keep its progress until the user resumes.
      if (task.job.status !== "running") await checkpoint(task);
      patchJob(task, {
        status: "reconnecting",
        phase: "reconnecting",
        pauseUnsupported: false,
        cancelUnsupported: false,
        speedBps: undefined,
      });
      // Pause releases the host slot and invalidates this attempt's deadline. On
      // resume, check the current connection before charging another retry.
      for (;;) {
        const wait = new AbortController();
        const stopped = new Promise<boolean>((resolve) => {
          task.stopReconnect = () => {
            wait.abort();
            resolve(false);
          };
        });
        const online = await Promise.race([
          hooks.waitForHostReconnect(task.spec.hostId, wait.signal),
          stopped,
        ]);
        task.stopReconnect = undefined;
        if (wait.signal.aborted || task.job.status !== "reconnecting") {
          await checkpoint(task);
          continue;
        }
        if (!online) throw err;
        break;
      }
      task.stagingMs = 0;
      patchJob(task, {
        transferId: makeTransferId(task.job.direction === "upload" ? "xfer-up" : "xfer-dl"),
        status: "running",
        phase: "preparing",
        transferredBytes: 0,
        percent: 0,
        folderDone: undefined,
        folderFiles: undefined,
        startedAtMs: performance.now(),
      });
    }
  }
}

function markTrackerStepDone(trackerId: number): void {
  const tracker = activeTrackers.get(trackerId);
  if (!tracker) return;
  tracker.remaining -= 1;
  if (tracker.remaining <= 0) {
    activeTrackers.delete(trackerId);
    latestHooks?.onBatchFinished?.({
      side: tracker.side,
      hostId: tracker.hostId,
      targetId: tracker.targetId,
      destDir: tracker.destDir,
      batchId: tracker.batchId,
    });
  }
}

async function resolveUploadConflict(
  spec: Extract<FileTransferTaskSpec, { kind: "upload_local" | "upload_web_file" }>,
  task: InternalQueuedTask,
  hooks: FileTransferRunnerHooks
): Promise<
  | { action: "skip"; existingPath: string }
  | { action: "upload"; destDir: string | null; renamedFileName?: string }
> {
  const policy: FileTransferConflictPolicy = spec.conflictPolicy ?? "overwrite";
  const destDir = spec.destDir;
  if (policy === "overwrite" || !destDir || !hooks.listRemoteFiles) {
    return { action: "upload", destDir };
  }

  let existingNames: string[] = [];
  try {
    const listing = await runWithTransientReconnectRetry(task, hooks, () =>
      hooks.listRemoteFiles!(spec.hostId, spec.targetId, destDir)
    );
    existingNames = (listing?.entries ?? []).map((e) => e.name);
  } catch {
    // Target directory may not exist yet; proceed without conflict.
    return { action: "upload", destDir };
  }

  const lowerTarget = spec.fileName.toLowerCase();
  const hasConflict = existingNames.some((n) => n.toLowerCase() === lowerTarget);
  if (!hasConflict) {
    return { action: "upload", destDir };
  }

  const trimmedDir = destDir.replace(/\/+$/, "");
  if (policy === "skip") {
    return {
      action: "skip",
      existingPath: `${trimmedDir}/${spec.fileName}`,
    };
  }

  const { uniqueFileName, uniqueSubDirName } = resolveUniqueConflictName(
    spec.fileName,
    existingNames
  );
  if (spec.kind === "upload_web_file") {
    return {
      action: "upload",
      destDir,
      renamedFileName: uniqueFileName,
    };
  }

  const renamedSubDir = `${trimmedDir}/${uniqueSubDirName}`;
  if (task.job.status !== "running") await checkpoint(task);
  await hooks.createRemoteDir(spec.hostId, spec.targetId, renamedSubDir).catch(() => {});
  return {
    action: "upload",
    destDir: renamedSubDir,
  };
}

function requestNativeControl(
  task: InternalQueuedTask,
  action: "pause" | "resume" | "cancel"
): void {
  const transfer = task.transport;
  const control = transfer?.control;
  if (!transfer || !control) return;

  // A cancel can follow an in-flight pause or resume. Serialize commands for this attempt only.
  transfer.pending = (transfer.pending ?? Promise.resolve()).then(async () => {
    if (task.transport !== transfer) return;
    if (task.job.status === "cancelling" && action !== "cancel") return;
    try {
      let result = await control(transfer.id, action);
      // IPC delivery can race registration of the original native operation.
      for (let retry = 0; result === "not_found" && retry < 5; retry += 1) {
        await new Promise((resolve) => setTimeout(resolve, 40));
        if (task.transport !== transfer) return;
        result = await control(transfer.id, action);
      }
      if (task.transport !== transfer) return;
      if (result === "finished" || result === "cancelled") return; // original RPC owns the result
      if (result === "paused" || result === "running") transfer.paused = result === "paused";
      if (task.job.status === "cancelling" && action !== "cancel") return;
      if (task.job.status === "pausing" && action === "resume") return;
      if (result === "unsupported") {
        patchJob(task, action === "cancel" ? { cancelUnsupported: true } : { pauseUnsupported: true });
      }
      if (result === "not_found") throw new Error("file_transfer_control_unavailable");
    } catch (err) {
      if (task.transport !== transfer) return;
      if (task.job.status === "cancelling" && action !== "cancel") return;
      latestHooks?.onToast?.(latestHooks.localizeError?.(err) ?? String(err));
    }
    if (transfer.paused) suspendTask(task);
    else patchJob(task, { status: "running" });
  });
}

async function runTransfer<T>(
  task: InternalQueuedTask,
  hooks: FileTransferRunnerHooks,
  op: (transferId: string) => Promise<T>
): Promise<T> {
  return runWithTransientReconnectRetry(task, hooks, async () => {
    const control = hooks.controlFileTransfer;
    let canCancel = Boolean(control);
    if (control && task.job.direction === "upload" && hooks.fileTransferCapabilities) {
      const caps = await hooks.fileTransferCapabilities(task.spec.hostId);
      if (task.job.status !== "running") await checkpoint(task);
      canCancel = caps.cancelUpload;
    }
    const id = task.job.transferId!;
    task.transport = { id, control, paused: false };
    patchJob(task, { pauseUnsupported: !control, cancelUnsupported: !canCancel });
    try {
      return await op(id);
    } finally {
      task.transport = undefined;
      // A disconnect while paused may have freed the last slot in this direction.
      if (task.job.status === "paused" || task.job.status === "queued" || task.job.status === "pausing") {
        const resuming = task.job.status === "queued" && runningHosts.get(task.spec.hostId) === task;
        patchJob(task, {
          status: resuming ? "running" : task.job.status,
          pauseUnsupported: false,
          cancelUnsupported: false,
        });
        scheduleHostWorkers();
      }
    }
  });
}

interface TransferResult {
  detail: string;
  sizeBytes?: number;
  instant_dedup_hit?: boolean;
  skippedReason?: FileTransferSkippedReason;
}

async function runUpload(
  task: InternalQueuedTask,
  spec: Extract<FileTransferTaskSpec, { kind: "upload_local" | "upload_web_file" }>,
  hooks: FileTransferRunnerHooks
): Promise<TransferResult> {
  const conflict = await resolveUploadConflict(spec, task, hooks);
  if (task.job.status !== "running") await checkpoint(task);
  if (conflict.action === "skip") {
    return { detail: conflict.existingPath, skippedReason: "existing_skipped" };
  }
  if (conflict.destDir && conflict.destDir !== spec.destDir) {
    patchJob(task, { toPath: conflict.destDir });
  }
  if (conflict.renamedFileName) patchJob(task, { fileName: conflict.renamedFileName });

  const push = (path: string) => runTransfer(task, hooks, (transferId) =>
    hooks.pushLocalFile(spec.hostId, spec.targetId, path, conflict.destDir, transferId)
  );
  if (spec.kind === "upload_local") return push(spec.localPath);
  if (!hooks.stageLocalFile) throw new Error("stageLocalFile handler unavailable");
  const file = conflict.renamedFileName && typeof File !== "undefined"
    ? new File([spec.file], conflict.renamedFileName, {
        type: spec.file.type,
        lastModified: spec.file.lastModified,
      })
    : spec.file;
  const path = await hooks.stageLocalFile(file, () => checkpoint(task));
  task.stagingMs = performance.now() - task.job.startedAtMs!;
  try {
    return await push(path);
  } finally {
    // This staging file belongs to this job alone. Batch registrations reuse their own path.
    await hooks.discardStagedFile?.(path).catch((err) => {
      const error = "upload_cleanup_failed: " + String(err);
      hooks.onToast?.(hooks.localizeError?.(error) ?? error);
    });
  }
}

async function runTask(
  task: InternalQueuedTask,
  hooks: FileTransferRunnerHooks
): Promise<TransferResult> {
  const { spec } = task;
  switch (spec.kind) {
    case "create_remote_dir":
      await runWithTransientReconnectRetry(task, hooks, () => {
        // This metadata RPC has no transfer handle and finishes atomically.
        patchJob(task, { pauseUnsupported: true, cancelUnsupported: true });
        return hooks.createRemoteDir(spec.hostId, spec.targetId, spec.remoteDir);
      });
      return { detail: spec.remoteDir };
    case "upload_local":
    case "upload_web_file":
      return runUpload(task, spec, hooks);
    case "download_dir": {
      const out = await runTransfer(task, hooks, (id) =>
        hooks.pullRemoteDir(spec.targetId, [spec.remotePath], spec.localDest, spec.hostId, id)
      );
      return {
        detail: out.stagedPaths[0] ?? spec.localDest,
        sizeBytes: out.totalBytes || spec.sizeBytes,
      };
    }
    case "download_file":
      return runTransfer(task, hooks, (id) =>
        hooks.pullRemoteFile(spec.hostId, spec.targetId, spec.remotePath, spec.localDest, id)
      );
  }
}

function finishTask(task: InternalQueuedTask): void {
  if (!activeTasks.delete(task.job.id)) return;
  releaseHost(task);
  markTrackerStepDone(task.trackerId);
  maybeRunHostCleanups(task.spec.hostId);
}

async function executeQueuedTask(task: InternalQueuedTask, hooks: FileTransferRunnerHooks): Promise<void> {
  const { spec } = task;
  try {
    const result = await runTask(task, hooks);
    const { job } = task;
    const elapsedMs = Math.max(1, Math.round(performance.now() - job.startedAtMs!));
    const transferMs = Math.max(1, elapsedMs - (task.stagingMs ?? 0));
    const sizeBytes = result.sizeBytes ?? job.sizeBytes;
    const speedBps = !result.instant_dedup_hit && !result.skippedReason && sizeBytes > 0
      ? Math.round((sizeBytes * 1000) / transferMs)
      : undefined;
    const download = job.direction === "download";
    patchJob(task, {
      status: "done",
      phase: "transferring",
      sizeBytes,
      transferredBytes: sizeBytes,
      totalBytes: Math.max(sizeBytes, job.totalBytes ?? 0),
      percent: 100,
      detail: result.detail,
      skippedReason: result.skippedReason ?? job.skippedReason,
      dedupHit: result.instant_dedup_hit,
      elapsedMs: result.skippedReason ? 0 : elapsedMs,
      speedBps,
      folderDone: job.folderFiles?.length ?? job.folderDone,
      localPath: download ? result.detail : job.localPath,
    });
    if (!spec.batchId && spec.kind !== "create_remote_dir" && !result.skippedReason) {
      const format = download ? hooks.formatDownloadDoneToast : hooks.formatUploadDoneToast;
      hooks.onToast?.(format?.(result.detail) ?? result.detail);
    }
  } catch (err) {
    if (String(err) === CANCELLED || (err instanceof Error && err.message === CANCELLED)) {
      patchJob(task, { status: "cancelled", speedBps: undefined });
    } else {
      const detail = hooks.localizeError?.(err) ?? String(err);
      patchJob(task, { status: "error", detail, speedBps: undefined });
      if (!spec.batchId || (spec.kind === "create_remote_dir" && !spec.folderId)) {
        hooks.onToast?.(detail);
      }
    }
  } finally {
    finishTask(task);
    scheduleHostWorkers();
  }
}

function startTask(task: InternalQueuedTask, hooks: FileTransferRunnerHooks): void {
  runningHosts.set(task.spec.hostId, task);
  const now = performance.now();
  const pausedMs = task.pausedAt === undefined ? 0 : now - task.pausedAt;
  const startedAtMs = task.job.startedAtMs === undefined ? now : task.job.startedAtMs + pausedMs;
  task.priority = false;
  task.pausedAt = undefined;
  if (task.transport) {
    // Keep the queued state while the host confirms the original handle is running again.
    patchJob(task, { startedAtMs });
    requestNativeControl(task, "resume");
    return;
  }
  patchJob(task, {
    status: task.job.phase === "reconnecting" ? "reconnecting" : "running",
    startedAtMs,
  });
  if (!task.started) {
    task.started = true;
    void executeQueuedTask(task, hooks);
  } else {
    wakeTask(task);
  }
}

function scheduleHostWorkers(): void {
  if (!latestHooks || runningHosts.size >= MAX_CONCURRENT_HOSTS) return;
  const open = new Map<string, number>();
  const slot = (task: InternalQueuedTask) => task.spec.hostId + ":" + task.job.direction;
  for (const task of activeTasks.values()) {
    if (task.transport) open.set(slot(task), (open.get(slot(task)) ?? 0) + 1);
  }
  // Map iteration preserves enqueue order even when every job in a folder is paused.
  for (const priority of [true, false]) {
    for (const task of activeTasks.values()) {
      if (runningHosts.size >= MAX_CONCURRENT_HOSTS) return;
      if (task.job.status !== "queued" || Boolean(task.priority) !== priority) continue;
      if (runningHosts.has(task.spec.hostId)) continue;
      if (
        !task.transport && task.spec.kind !== "create_remote_dir" &&
        (open.get(slot(task)) ?? 0) >= MAX_OPEN_TRANSFERS_PER_DIRECTION
      ) continue;
      startTask(task, latestHooks);
    }
  }
}

/**
 * Enqueues a batch of file/folder transfer tasks into the persistent per-host serial /
 * cross-host bounded-parallel (`MAX_CONCURRENT_HOSTS = 3`) worker queue so transfers survive
 * component unmounts, slow relay hosts never head-of-line block LAN hosts, and transient
 * disconnects auto-resume cleanly.
 */
export function enqueueFileTransferTasks(
  tasks: EnqueueTransferInput[],
  hooks: FileTransferRunnerHooks,
  options?: EnqueueTransferBatchOptions
): { jobIds: string[]; hadActiveJobs: boolean } {
  return enqueueTasks(tasks, hooks, options, false);
}

function enqueueTasks(
  tasks: EnqueueTransferInput[],
  hooks: FileTransferRunnerHooks,
  options: EnqueueTransferBatchOptions | undefined,
  retry: boolean
): { jobIds: string[]; hadActiveJobs: boolean } {
  latestHooks = hooks;
  if (tasks.length === 0) {
    return {
      jobIds: [],
      hadActiveJobs: jobsSnapshot.some((j) => isActiveStatus(j.status)),
    };
  }

  const hadActiveJobs = jobsSnapshot.some((j) => isActiveStatus(j.status));
  const trackerByGroupKey = new Map<string, number>();

  const getOrCreateTrackerId = (spec: FileTransferTaskSpec): number => {
    const side: "local" | "remote" =
      spec.kind === "download_file" || spec.kind === "download_dir" ? "local" : "remote";
    const destDir =
      spec.kind === "download_file" || spec.kind === "download_dir"
        ? spec.localDest
        : spec.batchDestDir;
    const key = `${side}::${spec.hostId}::${spec.targetId}::${destDir ?? ""}::${spec.batchId ?? ""}`;
    const existing = trackerByGroupKey.get(key);
    if (existing !== undefined) {
      const tr = activeTrackers.get(existing);
      if (tr) tr.remaining += 1;
      return existing;
    }
    const id = nextTrackerSeq++;
    activeTrackers.set(id, {
      side,
      hostId: spec.hostId,
      targetId: spec.targetId,
      destDir,
      batchId: spec.batchId,
      remaining: 1,
    });
    trackerByGroupKey.set(key, id);
    return id;
  };

  const newJobs: FileTransferJob[] = [];
  const jobIds: string[] = [];

  for (const rawSpec of tasks) {
    const spec: FileTransferTaskSpec = {
      ...rawSpec,
      batchId: rawSpec.batchId ?? options?.batchId,
      batchLabel: rawSpec.batchLabel ?? options?.batchLabel,
      hostName: rawSpec.hostName ?? options?.hostName,
      conflictPolicy: rawSpec.conflictPolicy ?? options?.conflictPolicy,
    };

    if (spec.batchId && cancelledBatchIds.has(spec.batchId) && !retry) continue;
    const isDownload = spec.kind === "download_file" || spec.kind === "download_dir";
    const createDir = spec.kind === "create_remote_dir";
    const prefix = isDownload ? "dl" : "up";
    const id = makeTransferId(prefix);
    const localPath = createDir || (spec.kind === "upload_local" && !spec.staged)
      ? spec.localPath
      : undefined;
    const fileName = createDir ? spec.remoteDir.split(/[\\/]/).pop() || spec.remoteDir : spec.fileName;
    const sizeBytes = createDir ? 0 : spec.sizeBytes;
    const job: FileTransferJob = {
      id,
      transferId: makeTransferId("xfer-" + prefix),
      hostId: spec.hostId,
      hostName: spec.hostName,
      targetId: spec.targetId,
      batchId: spec.batchId,
      batchLabel: spec.batchLabel,
      folderId: spec.folderId,
      folderName: spec.folderName,
      folderPath: spec.folderPath,
      localPath,
      isDirectory: createDir || spec.kind === "download_dir",
      conflictPolicy: spec.conflictPolicy,
      skippedReason: spec.skippedReason,
      direction: isDownload ? "download" : "upload",
      fileName,
      sizeBytes,
      transferredBytes: 0,
      totalBytes: sizeBytes,
      percent: 0,
      phase: "preparing",
      fromPath: isDownload ? spec.remotePath : localPath ?? fileName,
      toPath: isDownload ? spec.localDest : createDir ? spec.remoteDir : spec.destDir ?? "/sdcard/Download/KukuShare",
      status: "queued",
    };
    activeTasks.set(id, { spec, job, trackerId: getOrCreateTrackerId(spec) });
    // Older callers also use invisible mkdir steps that only prepare a destination.
    if (createDir && !spec.folderId) continue;
    newJobs.push(job);
    jobIds.push(id);
    taskSpecByJobId.set(id, spec);
  }

  if (newJobs.length > 0) {
    updateJobs((prev) => [...newJobs.slice().reverse(), ...prev]);
  }

  scheduleHostWorkers();
  return { jobIds, hadActiveJobs };
}

export function canControlFileTransferJob(
  job: FileTransferJob,
  action: FileTransferJobAction
): boolean {
  switch (action) {
    case "pause":
      return !job.pauseUnsupported &&
        (job.status === "queued" || job.status === "running" || job.status === "reconnecting");
    case "resume":
      return job.status === "paused";
    case "cancel":
      return !job.cancelUnsupported && isActiveStatus(job.status) && job.status !== "cancelling";
    case "retry":
      return job.status === "error" || job.status === "cancelled";
    case "remove":
      return isTerminalStatus(job.status);
  }
}

/** Each dispatch owns the outstanding preparation and connection attempts of one batch. */
export function registerBatchDispatch(batchId: string, cancel: () => void): () => void {
  cancelledBatchIds.delete(batchId);
  batchDispatches.set(batchId, cancel);
  notifyJobListeners();
  return () => {
    if (batchDispatches.get(batchId) !== cancel) return;
    batchDispatches.delete(batchId);
    notifyJobListeners();
  };
}

function stopBatchDispatch(batchId: string): void {
  cancelledBatchIds.add(batchId);
  batchDispatches.get(batchId)?.();
  if (batchDispatches.delete(batchId)) notifyJobListeners();
}

function controlTasks(
  selected: Set<string>,
  action: "pause" | "resume" | "cancel"
): number {
  const cancelled: InternalQueuedTask[] = [];
  const changed = new Map<string, FileTransferJob>();
  for (const id of selected) {
    const task = activeTasks.get(id);
    if (!task) continue;
    if (action === "cancel") task.stopRetry = true;
    if (!canControlFileTransferJob(task.job, action)) continue;
    let status: FileTransferJob["status"];
    if (action === "pause") {
      if (task.job.status === "queued" && runningHosts.get(task.spec.hostId) !== task) {
        status = "paused";
      } else if (task.job.status === "reconnecting") {
        task.stopReconnect?.();
        task.pausedAt = performance.now();
        releaseHost(task);
        status = "paused";
      } else {
        status = "pausing";
        if (task.transport) requestNativeControl(task, "pause");
      }
    } else if (action === "resume") {
      task.priority = selected.size === 1;
      status = "queued";
    } else if (!task.started) {
      status = "cancelled";
      cancelled.push(task);
    } else {
      status = "cancelling";
      if (task.transport) requestNativeControl(task, "cancel");
      task.stopReconnect?.();
      wakeTask(task);
    }
    task.job = { ...task.job, status };
    changed.set(id, task.job);
  }
  if (!changed.size) return 0;
  // Publish the entire selection before releasing any slot or invoking a completion callback.
  updateJobs((jobs) => jobs.map((job) => changed.get(job.id) ?? job));
  for (const task of cancelled) finishTask(task);
  scheduleHostWorkers();
  return changed.size;
}

function retryJobs(ids: Set<string>, hooks: FileTransferRunnerHooks | null): string[] {
  if (!hooks) return [];
  const specs: FileTransferTaskSpec[] = [];
  const replaced = new Set<string>();
  for (const job of jobsSnapshot) {
    if (!ids.has(job.id) || !canControlFileTransferJob(job, "retry")) continue;
    const spec = taskSpecByJobId.get(job.id);
    if (spec) {
      specs.push(spec);
      replaced.add(job.id);
    }
  }
  if (!specs.length) return [];
  updateJobs((jobs) => jobs.filter((job) => !replaced.has(job.id)));
  // Snapshot order is newest first. Recreate parent directories before their children.
  return enqueueTasks(specs.reverse(), hooks, undefined, true).jobIds;
}

export function controlFileTransferJobs(
  jobIds: readonly string[],
  action: FileTransferJobAction,
  options?: { allHosts?: boolean }
): void {
  const selected = new Set(jobIds);
  if (action === "remove") {
    updateJobs((jobs) => jobs.filter((job) => !selected.has(job.id) || !isTerminalStatus(job.status)));
    return;
  }
  if (action === "retry") {
    retryJobs(selected, latestHooks);
    return;
  }
  if (action === "cancel" && options?.allHosts) {
    for (const batchId of batchDispatches.keys()) {
      stopBatchDispatch(batchId);
      for (const task of activeTasks.values()) {
        if (task.spec.batchId === batchId) selected.add(task.job.id);
      }
    }
  }
  controlTasks(selected, action);
}

export function cancelBatchTransfers(batchId: string): number {
  if (!batchId) return 0;
  stopBatchDispatch(batchId);
  const selected = new Set<string>();
  for (const task of activeTasks.values()) {
    if (task.spec.batchId === batchId) selected.add(task.job.id);
  }
  return controlTasks(selected, "cancel");
}

export function retryFailedBatchTransfers(
  batchId: string,
  hooks?: FileTransferRunnerHooks,
  hostIds?: string[]
): { jobIds: string[] } {
  if (!batchId) return { jobIds: [] };
  const hosts = hostIds?.length ? new Set(hostIds) : null;
  const selected = new Set<string>();
  for (const job of jobsSnapshot) {
    if (job.batchId !== batchId || (hosts && !hosts.has(job.hostId ?? ""))) continue;
    selected.add(job.id);
  }
  return { jobIds: retryJobs(selected, hooks ?? latestHooks) };
}

/** Updates runner hooks when `TransferToolsView` re-mounts after switching tabs. */
export function updateFileTransferRunnerHooks(hooks: FileTransferRunnerHooks): void {
  latestHooks = hooks;
}

/** Test-only reset helper for deterministic unit tests. */
export function resetFileTransferStoreForTests(): void {
  jobsSnapshot = [];
  jobListeners.clear();
  rememberedLocalPath = null;
  rememberedLocalHistory = [];
  rememberedRemotePathByTarget.clear();
  rememberedRemoteHistoryByTarget.clear();
  activeTasks.clear();
  runningHosts.clear();
  activeTrackers.clear();
  taskSpecByJobId.clear();
  batchDispatches.clear();
  cancelledBatchIds.clear();
  batchHostCleanups.clear();
  nextTrackerSeq = 1;
  latestHooks = null;
  progressUnlistenFn?.();
  progressUnlistenFn = null;
  progressListenerSetupStarted = false;
}
