interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
  beforeEach(fn: () => void | Promise<void>): void;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it, beforeEach }: NodeTestApi = (await import(
  NODE_TEST_SPEC
)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  activeFileTransferHostIds,
  applyFileTransferProgressPayload,
  cancelBatchTransfers,
  canControlFileTransferJob,
  clearFinishedFileTransferJobs,
  controlFileTransferJobs,
  enqueueFileTransferTasks,
  ensureFileTransferProgressListener,
  getBatchTransferSummary,
  getFileTransferJobsSnapshot,
  getRememberedLocalDir,
  getRememberedLocalHistory,
  getRememberedRemoteDir,
  getRememberedRemoteHistory,
  isTransientTransferConnectionError,
  MAX_CONCURRENT_HOSTS,
  registerBatchDispatch,
  registerBatchHostCleanup,
  resetFileTransferStoreForTests,
  resolveUniqueConflictName,
  retryFailedBatchTransfers,
  setRememberedLocalDir,
  setRememberedRemoteDir,
  summarizeTransferJobs,
  type FileTransferRunnerHooks,
  type RemoteFileTransferProgressPayload,
} from "./fileTransferStore.ts";
import {
  isDesktopBatchTarget,
  resolveBatchDestDir,
  sanitizeBatchCustomSubpath,
} from "./batchFilePush.ts";

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flushMicrotasks(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await new Promise((r) => setTimeout(r, 5));
  }
}

function upload(fileName: string, hostId = "host") {
  return {
    kind: "upload_local" as const,
    hostId,
    targetId: "disp-0",
    localPath: "/tmp/" + fileName,
    fileName,
    sizeBytes: 100,
    destDir: "/dest",
    batchDestDir: "/dest",
  };
}

const success = { package_name: null, detail: "/dest/done", instant_dedup_hit: false };

function runner(overrides: Partial<FileTransferRunnerHooks>): FileTransferRunnerHooks {
  return {
    createRemoteDir: async () => {},
    pushLocalFile: async () => success,
    pullRemoteFile: async () => success,
    pullRemoteDir: async () => ({ stagedPaths: [], totalBytes: 0, seq: 0 }),
    ...overrides,
  };
}

function currentJob(id: string) {
  return getFileTransferJobsSnapshot().find((job) => job.id === id)!;
}

void describe("file transfer queue controls", () => {
  beforeEach(() => resetFileTransferStoreForTests());

  void it("waits for safe pause, gives a resumed file the next slot and preserves its original RPC", async () => {
    const first = createDeferred<typeof success>();
    const second = createDeferred<typeof success>();
    const paused = createDeferred<"paused">();
    const resumed = createDeferred<"running">();
    const calls: string[] = [];
    const finished: string[] = [];
    const hooks = runner({
      pushLocalFile: async (_host, _target, path) => {
        calls.push(path);
        if (path === "/tmp/a") return first.promise;
        if (path === "/tmp/b") return second.promise;
        return success;
      },
      controlFileTransfer: async (id, action) => {
        calls.push(action + ":" + id);
        return action === "pause" ? paused.promise : resumed.promise;
      },
      onBatchFinished: ({ hostId }) => finished.push(hostId),
    });
    const { jobIds: [a, b, c] } = enqueueFileTransferTasks([upload("a"), upload("b"), upload("c")], hooks);
    await flushMicrotasks(1);
    const id = currentJob(a).transferId!;
    applyFileTransferProgressPayload({ transferId: id, transferredBytes: 40, totalBytes: 100 });
    controlFileTransferJobs([a], "pause");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "pausing");
    assert.equal(currentJob(b).status, "queued");
    paused.resolve("paused");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "paused");
    assert.equal(currentJob(b).status, "running");
    controlFileTransferJobs([a], "resume");
    assert.equal(currentJob(a).status, "queued");
    second.resolve(success);
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "queued");
    assert.equal(currentJob(c).status, "queued");
    resumed.resolve("running");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "running");
    assert.equal(currentJob(a).percent, 40);
    assert.equal(currentJob(a).transferId, id);
    assert.deepEqual(calls, ["/tmp/a", "pause:" + id, "/tmp/b", "resume:" + id]);
    first.resolve(success);
    await flushMicrotasks(1);
    assert.equal(currentJob(c).status, "done");
    assert.deepEqual(finished, ["host"]);
  });

  void it("cancels a parked upload after cleanup without releasing another task's slot", async () => {
    const first = createDeferred<typeof success>();
    const second = createDeferred<typeof success>();
    const hooks = runner({
      pushLocalFile: async (_host, _target, path) => {
        if (path === "/tmp/a") return first.promise;
        if (path === "/tmp/b") return second.promise;
        return success;
      },
      controlFileTransfer: async (_id, action) => action === "pause" ? "paused" : "cancelled",
    });
    const { jobIds: [a, b, c] } = enqueueFileTransferTasks([upload("a"), upload("b"), upload("c")], hooks);
    await flushMicrotasks(1);
    controlFileTransferJobs([a], "pause");
    await flushMicrotasks(1);
    controlFileTransferJobs([a], "cancel");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "cancelling");
    first.reject("file_transfer_cancelled");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "cancelled");
    assert.equal(currentJob(b).status, "running");
    assert.equal(currentJob(c).status, "queued");
    second.resolve(success);
    await flushMicrotasks(1);
    controlFileTransferJobs([b, c], "remove");
    assert.deepEqual(getFileTransferJobsSnapshot().map((job) => job.id), [a]);
    controlFileTransferJobs([a], "remove");
    assert.equal(getFileTransferJobsSnapshot().length, 0);
  });

  void it("serializes a second pause with an unconfirmed resume and ignores stale control replies", async () => {
    const original = createDeferred<typeof success>();
    const resumeAck = createDeferred<"running">();
    const cancelAck = createDeferred<"cancelled">();
    const commands: string[] = [];
    const hooks = runner({
      pushLocalFile: () => original.promise,
      controlFileTransfer: async (_id, action) => {
        commands.push(action);
        if (action === "resume") return resumeAck.promise;
        if (action === "cancel") return cancelAck.promise;
        return "paused";
      },
    });
    const { jobIds } = enqueueFileTransferTasks([upload("a")], hooks);
    await flushMicrotasks(1);
    controlFileTransferJobs(jobIds, "pause");
    await flushMicrotasks(1);
    controlFileTransferJobs(jobIds, "resume");
    controlFileTransferJobs(jobIds, "pause");
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "pausing");
    assert.deepEqual(commands, ["pause", "resume"]);
    resumeAck.resolve("running");
    await flushMicrotasks(1);
    assert.deepEqual(commands, ["pause", "resume", "pause"]);
    assert.equal(currentJob(jobIds[0]).status, "paused");
    controlFileTransferJobs(jobIds, "cancel");
    await flushMicrotasks(1);
    original.resolve(success);
    await flushMicrotasks(1);
    cancelAck.resolve("cancelled");
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "done");
  });

  void it("uses committed success or cleanup failure over a late cancellation request", async () => {
    const first = createDeferred<typeof success>();
    const second = createDeferred<typeof success>();
    const hooks = runner({
      pushLocalFile: async (host) => host === "a" ? first.promise : second.promise,
      controlFileTransfer: async () => "finished",
    });
    const { jobIds: [a, b] } = enqueueFileTransferTasks([upload("a", "a"), upload("b", "b")], hooks);
    await flushMicrotasks(1);
    controlFileTransferJobs([a, b], "cancel");
    await flushMicrotasks(1);
    first.resolve(success);
    second.reject("upload_cleanup_failed: peer disconnected");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "done");
    assert.equal(currentJob(b).status, "error");
    assert.equal(currentJob(b).detail, "upload_cleanup_failed: peer disconnected");
  });

  void it("never retries or reports cancellation when the upload commit reply was lost", async () => {
    const commit = createDeferred<typeof success>();
    let reconnects = 0;
    const hooks = runner({
      pushLocalFile: () => commit.promise,
      controlFileTransfer: async () => "finished",
      waitForHostReconnect: async () => { reconnects += 1; return true; },
    });
    const { jobIds: [a, b] } = enqueueFileTransferTasks([upload("a", "a"), upload("b", "b")], hooks);
    await flushMicrotasks(1);
    controlFileTransferJobs([a], "cancel");
    await flushMicrotasks(1);
    commit.reject("upload_commit: remote RPC timed out");
    await flushMicrotasks(1);
    assert.equal(currentJob(a).status, "error");
    assert.equal(currentJob(b).status, "error");
    assert.equal(reconnects, 0);
  });

  void it("retains a paused task through disconnection and ignores stale progress after retry", async () => {
    const first = createDeferred<typeof success>();
    const retry = createDeferred<typeof success>();
    const ids: string[] = [];
    let reconnects = 0;
    const hooks = runner({
      pushLocalFile: async (_host, _target, _path, _dest, id) => {
        ids.push(id);
        return ids.length === 1 ? first.promise : retry.promise;
      },
      controlFileTransfer: async () => "paused",
      waitForHostReconnect: async () => { reconnects += 1; return true; },
    });
    const { jobIds: [id] } = enqueueFileTransferTasks([upload("a")], hooks);
    await flushMicrotasks(1);
    applyFileTransferProgressPayload({ transferId: ids[0], transferredBytes: 60, totalBytes: 100 });
    controlFileTransferJobs([id], "pause");
    await flushMicrotasks(1);
    first.reject("remote peer disconnected");
    await flushMicrotasks(1);
    assert.equal(currentJob(id).status, "paused");
    assert.equal(currentJob(id).percent, 60);
    assert.equal(reconnects, 0);
    assert.deepEqual(activeFileTransferHostIds(getFileTransferJobsSnapshot()), ["host"]);
    controlFileTransferJobs([id], "resume");
    await flushMicrotasks(1);
    assert.equal(reconnects, 1);
    assert.equal(ids.length, 2);
    assert.ok(ids[0] !== ids[1]);
    applyFileTransferProgressPayload({ transferId: ids[0], transferredBytes: 99 });
    assert.equal(currentJob(id).percent, 0);
    retry.resolve(success);
    await flushMicrotasks(1);
    assert.equal(currentJob(id).status, "done");
  });

  void it("starts a fresh reconnect check after a pause outlasts the previous wait", async () => {
    const previous = createDeferred<boolean>();
    let attempts = 0;
    let waits = 0;
    const hooks = runner({
      pushLocalFile: async () => {
        if (++attempts === 1) throw new Error("remote peer disconnected");
        return success;
      },
      waitForHostReconnect: async () => ++waits === 1 ? previous.promise : true,
    });
    const { jobIds } = enqueueFileTransferTasks([upload("a")], hooks);
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "reconnecting");
    controlFileTransferJobs(jobIds, "pause");
    previous.resolve(false);
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "paused");
    controlFileTransferJobs(jobIds, "resume");
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "done");
    assert.equal(waits, 2);
    assert.equal(attempts, 2);
  });

  void it("can cancel a reconnect immediately and never re-dispatch it on a late reconnect", async () => {
    const reconnect = createDeferred<boolean>();
    let attempts = 0;
    const hooks = runner({
      pushLocalFile: async () => { attempts += 1; throw new Error("disconnected"); },
      waitForHostReconnect: () => reconnect.promise,
    });
    const { jobIds } = enqueueFileTransferTasks([upload("a")], hooks);
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "reconnecting");
    controlFileTransferJobs(jobIds, "pause");
    assert.equal(currentJob(jobIds[0]).status, "paused");
    controlFileTransferJobs(jobIds, "cancel");
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "cancelled");
    reconnect.resolve(true);
    await flushMicrotasks(1);
    assert.equal(attempts, 1);
  });

  void it("pauses a folder as a group and keeps the original file order on resume", async () => {
    const sequence: string[] = [];
    const folder = { folderId: "f", folderName: "docs", folderPath: "/tmp/docs" };
    const hooks = runner({
      pushLocalFile: async (_host, _target, path) => { sequence.push(path); return success; },
      createRemoteDir: async (_host, _target, dir) => { sequence.push(dir); },
    });
    const { jobIds: [a, b, c, d] } = enqueueFileTransferTasks([
      { ...upload("a"), ...folder },
      { ...folder, kind: "create_remote_dir", hostId: "host", targetId: "disp-0",
        remoteDir: "/dest/docs/empty", localPath: "/tmp/docs/empty", batchDestDir: "/dest" },
      { ...upload("b"), ...folder },
      upload("other", "other"),
    ], hooks);
    controlFileTransferJobs([a, b, c], "pause");
    await flushMicrotasks(1);
    const group = getFileTransferJobsSnapshot().filter((job) => job.folderId === "f");
    assert.equal(summarizeTransferJobs(group).activeJobs, 3);
    assert.ok(group.every((job) => job.status === "paused"));
    assert.equal(currentJob(b).localPath, "/tmp/docs/empty");
    assert.equal(currentJob(d).status, "done");
    const cleanups: string[] = [];
    registerBatchHostCleanup("other-batch", "host", () => cleanups.push("host"));
    assert.deepEqual(cleanups, []);
    controlFileTransferJobs([c, b, a], "resume");
    await flushMicrotasks(1);
    assert.deepEqual(sequence, ["/tmp/other", "/tmp/a", "/dest/docs/empty", "/tmp/b"]);
    assert.deepEqual(cleanups, ["host"]);
  });

  void it("keeps a paused staging operation interruptible and discards a late staging result", async () => {
    const preparing = createDeferred<void>();
    const staged = createDeferred<string>();
    const discarded: string[] = [];
    const uploads: string[] = [];
    const hooks = runner({
      stageLocalFile: async (_file, checkpoint) => {
        await preparing.promise;
        await checkpoint?.();
        return staged.promise;
      },
      discardStagedFile: async (path) => { discarded.push(path); },
      pushLocalFile: async (_host, _target, path) => { uploads.push(path); return success; },
    });
    const { jobIds: [id] } = enqueueFileTransferTasks([
      { ...upload("web"), kind: "upload_web_file", file: new File(["a"], "web") },
      upload("other"),
    ], hooks);
    await flushMicrotasks(1);
    controlFileTransferJobs([id], "pause");
    preparing.resolve();
    await flushMicrotasks(1);
    assert.equal(currentJob(id).status, "paused");
    assert.deepEqual(uploads, ["/tmp/other"]);
    controlFileTransferJobs([id], "resume");
    await flushMicrotasks(1);
    controlFileTransferJobs([id], "cancel");
    staged.resolve("/staging/web");
    await flushMicrotasks(1);
    assert.deepEqual(discarded, ["/staging/web"]);
    assert.deepEqual(uploads, ["/tmp/other"]);
    assert.equal(currentJob(id).status, "cancelled");
  });

  void it("keeps late dispatches cancelled even after an explicit retry of one item", async () => {
    const calls: string[] = [];
    const hooks = runner({
      pushLocalFile: async (_host, _target, path) => { calls.push(path); return success; },
    });
    const dispatches: string[] = [];
    const stop = registerBatchDispatch("batch", () => dispatches.push("batch"));
    registerBatchDispatch("preparing", () => dispatches.push("preparing"));
    const { jobIds } = enqueueFileTransferTasks([upload("a"), upload("b")], hooks, { batchId: "batch" });
    controlFileTransferJobs(jobIds, "cancel", { allHosts: true });
    stop();
    await flushMicrotasks(1);
    assert.deepEqual(dispatches, ["batch", "preparing"]);
    assert.equal(getBatchTransferSummary("batch")!.cancelledJobs, 2);
    controlFileTransferJobs([jobIds[0]], "retry");
    const late = enqueueFileTransferTasks([upload("late")], hooks, { batchId: "batch" });
    enqueueFileTransferTasks([upload("new")], hooks, { batchId: "new" });
    await flushMicrotasks(1);
    assert.deepEqual(late.jobIds, []);
    assert.deepEqual(calls, ["/tmp/a", "/tmp/new"]);
    assert.equal(getBatchTransferSummary("batch")!.doneJobs, 1);
    assert.equal(getBatchTransferSummary("batch")!.cancelledJobs, 1);
  });

  void it("does not promise cancellation of an unsupported upload or pause an uncontrolled RPC", async () => {
    const first = createDeferred<typeof success>();
    const hooks = runner({
      pushLocalFile: async () => first.promise,
      fileTransferCapabilities: async () => ({ cancelUpload: false }),
      controlFileTransfer: async () => "unsupported",
    });
    const { jobIds: [a, b] } = enqueueFileTransferTasks([upload("a"), upload("b")], hooks);
    await flushMicrotasks(1);
    assert.ok(canControlFileTransferJob(currentJob(a), "pause"));
    assert.ok(!canControlFileTransferJob(currentJob(a), "cancel"));
    controlFileTransferJobs([a, b], "cancel");
    assert.equal(currentJob(a).status, "running");
    assert.equal(currentJob(b).status, "cancelled");
    first.resolve(success);
    await flushMicrotasks(1);
    const web = createDeferred<typeof success>();
    const { jobIds: [id] } = enqueueFileTransferTasks([upload("web")], runner({ pushLocalFile: () => web.promise }));
    await flushMicrotasks(1);
    assert.ok(!canControlFileTransferJob(currentJob(id), "pause"));
    assert.ok(!canControlFileTransferJob(currentJob(id), "cancel"));
    web.resolve(success);
    await flushMicrotasks(1);
  });

  void it("keeps eight paused handles, permits downloads and waits for slots before a ninth upload", async () => {
    const pending = createDeferred<typeof success>();
    let uploads = 0;
    const hooks = runner({
      pushLocalFile: async () => { uploads += 1; return pending.promise; },
      controlFileTransfer: async (_id, action) => action === "pause" ? "paused" : "running",
      pullRemoteFile: async () => ({ ...success, detail: "/tmp/download (1)" }),
    });
    const { jobIds } = enqueueFileTransferTasks([
      ...Array.from({ length: 9 }, (_, index) => upload(String(index))),
      { kind: "download_file", hostId: "host", targetId: "disp-0", remotePath: "/dest/download",
        fileName: "download", sizeBytes: 1, localDest: "/tmp" },
    ], hooks);
    for (const id of jobIds.slice(0, 8)) {
      await flushMicrotasks(1);
      controlFileTransferJobs([id], "pause");
    }
    await flushMicrotasks(1);
    assert.equal(uploads, 8);
    assert.equal(currentJob(jobIds[8]).status, "queued");
    assert.equal(currentJob(jobIds[9]).localPath, "/tmp/download (1)");
    controlFileTransferJobs(jobIds.slice(0, 8), "resume");
    await flushMicrotasks(1);
    assert.equal(currentJob(jobIds[0]).status, "running");
    pending.resolve(success);
    await flushMicrotasks(1);
    assert.equal(uploads, 9);
    assert.ok(getFileTransferJobsSnapshot().every((job) => job.status === "done"));
  });

  void it("tracks directory entries at equal byte offsets and exposes the actual download path", async () => {
    const gate = createDeferred<{ stagedPaths: string[]; totalBytes: number; seq: number }>();
    const { jobIds: [id] } = enqueueFileTransferTasks([{
      kind: "download_dir", hostId: "host", targetId: "disp-0", remotePath: "/dest/docs",
      fileName: "docs", sizeBytes: 0, localDest: "/tmp",
    }], runner({ pullRemoteDir: () => gate.promise }));
    const transferId = currentJob(id).transferId;
    applyFileTransferProgressPayload({ transfer_id: transferId, folder_files: ["a", "b"], folder_done: 0 });
    applyFileTransferProgressPayload({ transferId, folderDone: 1 });
    assert.equal(currentJob(id).folderDone, 1);
    assert.deepEqual(currentJob(id).folderFiles, ["a", "b"]);
    gate.resolve({ stagedPaths: ["/tmp/docs (1)"], totalBytes: 0, seq: 0 });
    await flushMicrotasks(1);
    applyFileTransferProgressPayload({ transferId, folderDone: 0 });
    assert.equal(currentJob(id).folderDone, 2);
    assert.equal(currentJob(id).localPath, "/tmp/docs (1)");
    assert.equal(currentJob(id).toPath, "/tmp");
  });
});

void describe("fileTransferStore persistence, progress, directory memory & reconnect retry", () => {
  beforeEach(() => {
    resetFileTransferStoreForTests();
  });

  void it("keeps browsing and unfinished jobs alive across desktop window closes", () => {
    const jobs = [
      { hostId: "a", status: "queued" },
      { hostId: "b", status: "reconnecting" },
      { hostId: "a", status: "running" },
      { hostId: "c", status: "running" },
      { hostId: "d", status: "done" },
      { hostId: "e", status: "error" },
      { hostId: "f", status: "cancelled" },
    ] as const;
    assert.deepEqual(activeFileTransferHostIds(jobs, "d"), ["a", "b", "c", "d"]);
    assert.deepEqual(activeFileTransferHostIds(jobs, "a"), ["a", "b", "c"]);
    assert.deepEqual(activeFileTransferHostIds(jobs), ["a", "b", "c"]);
    assert.deepEqual(activeFileTransferHostIds([], "browser"), ["browser"]);
    assert.deepEqual(activeFileTransferHostIds([]), []);
  });

  void it("preserves local and per-target remote directories across remounts and reconnects", () => {
    setRememberedLocalDir("/Users/demo/Projects", ["/Users/demo"]);
    setRememberedRemoteDir("host-a:disp-0", "D:\\Work", ["C:\\Users"]);

    assert.equal(getRememberedLocalDir(), "/Users/demo/Projects");
    assert.deepEqual(getRememberedLocalHistory(), ["/Users/demo"]);
    assert.equal(getRememberedRemoteDir("host-a:disp-0"), "D:\\Work");
    assert.deepEqual(getRememberedRemoteHistory("host-a:disp-0"), ["C:\\Users"]);
    assert.equal(getRememberedRemoteDir("host-b:disp-0"), null);
  });

  void it("tracks live byte progress percentages and persists jobs across listener updates", async () => {
    const emitter: {
      fn: ((ev: { payload: RemoteFileTransferProgressPayload }) => void) | null;
    } = { fn: null };
    ensureFileTransferProgressListener(async (_event, handler) => {
      emitter.fn = handler;
      return () => {
        emitter.fn = null;
      };
    });
    await flushMicrotasks();

    const uploadGate = createDeferred<{
      package_name: string | null;
      detail: string;
      instant_dedup_hit: boolean;
    }>();
    const batchesFinished: string[] = [];

    const hooks: FileTransferRunnerHooks = {
      createRemoteDir: async () => {},
      pushLocalFile: async () => uploadGate.promise,
      pullRemoteFile: async () => ({
        package_name: null,
        detail: "ok",
        instant_dedup_hit: false,
      }),
      pullRemoteDir: async () => ({ stagedPaths: [], totalBytes: 0, seq: 0 }),
      onBatchFinished: ({ side, destDir }) => {
        batchesFinished.push(`${side}:${destDir}`);
      },
    };

    const { jobIds } = enqueueFileTransferTasks(
      [
        {
          kind: "upload_local",
          hostId: "host-1",
          targetId: "disp-0",
          localPath: "/tmp/video.mp4",
          fileName: "video.mp4",
          sizeBytes: 1000,
          destDir: "/sdcard/Download",
          batchDestDir: "/sdcard/Download",
        },
        {
          kind: "upload_local",
          hostId: "host-1",
          targetId: "disp-0",
          localPath: "/tmp/doc.pdf",
          fileName: "doc.pdf",
          sizeBytes: 500,
          destDir: "/sdcard/Download",
          batchDestDir: "/sdcard/Download",
        },
      ],
      hooks
    );
    await flushMicrotasks();

    const snapWhileRunning = getFileTransferJobsSnapshot();
    assert.equal(snapWhileRunning.length, 2);
    const firstJob = snapWhileRunning.find((j) => j.id === jobIds[0])!;
    const secondJob = snapWhileRunning.find((j) => j.id === jobIds[1])!;
    assert.equal(firstJob.status, "running");
    assert.equal(secondJob.status, "queued");
    assert.ok(Boolean(firstJob.transferId));

    // Simulate incoming progress event while user switched to another tab
    emitter.fn?.({
      payload: {
        transfer_id: firstJob.transferId,
        phase: "transferring",
        transferred_bytes: 420,
        total_bytes: 1000,
        active: true,
      },
    });
    const afterPct = getFileTransferJobsSnapshot().find((j) => j.id === jobIds[0])!;
    assert.equal(afterPct.percent, 42);
    assert.equal(afterPct.transferredBytes, 420);
    assert.equal(afterPct.phase, "transferring");

    uploadGate.resolve({
      package_name: null,
      detail: "/sdcard/Download/video.mp4",
      instant_dedup_hit: false,
    });
    await flushMicrotasks(10);

    const doneSnap = getFileTransferJobsSnapshot();
    assert.equal(doneSnap.find((j) => j.id === jobIds[0])?.status, "done");
    assert.equal(doneSnap.find((j) => j.id === jobIds[0])?.percent, 100);
    assert.equal(doneSnap.find((j) => j.id === jobIds[1])?.status, "done");
    assert.deepEqual(batchesFinished, ["remote:/sdcard/Download"]);

    clearFinishedFileTransferJobs();
    assert.equal(getFileTransferJobsSnapshot().length, 0);

    // Direct call edge check: ignores missing transfer_id
    applyFileTransferProgressPayload({ transferred_bytes: 10, total_bytes: 100 });
  });

  void it("retries transient disconnect errors without dropping remaining queued files and isolates dir errors", async () => {
    let pushAttempts = 0;
    let reconnectCount = 0;
    const pushedFiles: string[] = [];

    const hooks: FileTransferRunnerHooks = {
      createRemoteDir: async (_h, _t, dir) => {
        if (dir.endsWith("/empty-fail")) {
          throw new Error("permission denied on subdir");
        }
      },
      pushLocalFile: async (_h, _t, localPath, destDir) => {
        if (localPath === "/tmp/a.bin") {
          pushAttempts += 1;
          if (pushAttempts === 1) {
            throw new Error("remote connection closed while awaiting RPC");
          }
        }
        pushedFiles.push(`${localPath}->${destDir}`);
        return {
          package_name: null,
          detail: `${destDir}/${localPath}`,
          instant_dedup_hit: false,
        };
      },
      pullRemoteFile: async () => ({
        package_name: null,
        detail: "ok",
        instant_dedup_hit: false,
      }),
      pullRemoteDir: async () => ({ stagedPaths: [], totalBytes: 0, seq: 0 }),
      waitForHostReconnect: async () => {
        reconnectCount += 1;
        return true;
      },
    };

    const { jobIds } = enqueueFileTransferTasks(
      [
        {
          kind: "create_remote_dir",
          hostId: "host-1",
          targetId: "disp-0",
          remoteDir: "/dest/empty-fail",
          batchDestDir: "/dest",
        },
        {
          kind: "upload_local",
          hostId: "host-1",
          targetId: "disp-0",
          localPath: "/tmp/a.bin",
          fileName: "a.bin",
          sizeBytes: 2048,
          destDir: "/dest",
          batchDestDir: "/dest",
        },
        {
          kind: "upload_local",
          hostId: "host-1",
          targetId: "disp-0",
          localPath: "/tmp/b.bin",
          fileName: "b.bin",
          sizeBytes: 1024,
          destDir: "/dest",
          batchDestDir: "/dest",
        },
      ],
      hooks
    );
    await flushMicrotasks(14);

    assert.equal(reconnectCount, 1);
    assert.equal(pushAttempts, 2);
    assert.deepEqual(pushedFiles, ["/tmp/a.bin->/dest", "/tmp/b.bin->/dest"]);
    assert.equal(getFileTransferJobsSnapshot().find((j) => j.id === jobIds[0])?.status, "done");
    assert.equal(getFileTransferJobsSnapshot().find((j) => j.id === jobIds[1])?.status, "done");
    assert.ok(isTransientTransferConnectionError("remote peer disconnected"));
    assert.ok(!isTransientTransferConnectionError("permission denied"));
  });

  void it("runs serially per host and bounded-parallel across hosts (slow host never blocks LAN host)", async () => {
    const slowHostGate = createDeferred<void>();
    const activeByHost = new Map<string, number>();
    let maxConcurrentHosts = 0;
    const orderByHost: Record<string, string[]> = {};
    const hostGates = new Map<string, ReturnType<typeof createDeferred<void>>>();

    const hooks: FileTransferRunnerHooks = {
      createRemoteDir: async () => {},
      pushLocalFile: async (hostId, _targetId, localPath) => {
        const cur = (activeByHost.get(hostId) ?? 0) + 1;
        assert.equal(cur, 1, `host ${hostId} must execute serially`);
        activeByHost.set(hostId, cur);
        maxConcurrentHosts = Math.max(maxConcurrentHosts, activeByHost.size);
        (orderByHost[hostId] ??= []).push(localPath);

        if (hostId === "slow-relay") {
          await slowHostGate.promise;
        } else if (hostGates.has(hostId)) {
          await hostGates.get(hostId)!.promise;
        }

        activeByHost.delete(hostId);
        return { package_name: null, detail: `${hostId}:${localPath}`, instant_dedup_hit: false };
      },
      pullRemoteFile: async () => ({
        package_name: null,
        detail: "ok",
        instant_dedup_hit: false,
      }),
      pullRemoteDir: async () => ({ stagedPaths: [], totalBytes: 0, seq: 0 }),
    };

    hostGates.set("host-3", createDeferred<void>());
    hostGates.set("host-4", createDeferred<void>());

    enqueueFileTransferTasks(
      [
        {
          kind: "upload_local",
          hostId: "slow-relay",
          hostName: "Slow Relay",
          targetId: "disp-0",
          localPath: "/tmp/file1.bin",
          fileName: "file1.bin",
          sizeBytes: 100,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-par",
          batchLabel: "Multi-Send (4 devices)",
        },
        {
          kind: "upload_local",
          hostId: "lan-fast",
          hostName: "Fast LAN",
          targetId: "disp-0",
          localPath: "/tmp/file1.bin",
          fileName: "file1.bin",
          sizeBytes: 100,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-par",
          batchLabel: "Multi-Send (4 devices)",
        },
        {
          kind: "upload_local",
          hostId: "lan-fast",
          hostName: "Fast LAN",
          targetId: "disp-0",
          localPath: "/tmp/file2.bin",
          fileName: "file2.bin",
          sizeBytes: 200,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-par",
          batchLabel: "Multi-Send (4 devices)",
        },
        {
          kind: "upload_local",
          hostId: "host-3",
          hostName: "Host 3",
          targetId: "disp-0",
          localPath: "/tmp/file1.bin",
          fileName: "file1.bin",
          sizeBytes: 100,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-par",
          batchLabel: "Multi-Send (4 devices)",
        },
        {
          kind: "upload_local",
          hostId: "host-4",
          hostName: "Host 4",
          targetId: "disp-0",
          localPath: "/tmp/file1.bin",
          fileName: "file1.bin",
          sizeBytes: 100,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-par",
          batchLabel: "Multi-Send (4 devices)",
        },
      ],
      hooks
    );

    await flushMicrotasks(8);

    // Fast LAN host finished BOTH files while slow-relay is still blocked!
    const lanJobs = getFileTransferJobsSnapshot().filter((j) => j.hostId === "lan-fast");
    assert.equal(lanJobs.length, 2);
    assert.ok(lanJobs.every((j) => j.status === "done"));
    assert.deepEqual(orderByHost["lan-fast"], ["/tmp/file1.bin", "/tmp/file2.bin"]);
    assert.ok(maxConcurrentHosts <= MAX_CONCURRENT_HOSTS);

    // Release remaining hosts
    slowHostGate.resolve();
    hostGates.get("host-3")!.resolve();
    hostGates.get("host-4")!.resolve();
    await flushMicrotasks(12);

    const summary = getBatchTransferSummary("batch-par");
    assert.ok(summary !== null);
    assert.equal(summary!.hostCount, 4);
    assert.equal(summary!.doneJobs, 5);
    assert.equal(summary!.allFinished, true);
    assert.equal(summary!.percent, 100);
  });

  void it("supports skip and rename conflict policies, batch cancel/retry, and ephemeral host cleanup", async () => {
    const pushedCalls: Array<{ hostId: string; destDir: string | null }> = [];
    const createdDirs: string[] = [];
    let failHostBOnce = true;
    const cleanedHosts: string[] = [];
    const hostCGate = createDeferred<void>();

    const hooks: FileTransferRunnerHooks = {
      createRemoteDir: async (_h, _t, dir) => {
        createdDirs.push(dir);
      },
      listRemoteFiles: async () => ({
        entries: [{ name: "report.pdf" }, { name: "report (1)" }],
      }),
      pushLocalFile: async (hostId, _t, _localPath, destDir) => {
        if (hostId === "host-c") {
          await hostCGate.promise;
        }
        if (hostId === "host-b" && failHostBOnce) {
          failHostBOnce = false;
          throw new Error("disk full on host-b");
        }
        pushedCalls.push({ hostId, destDir });
        return {
          package_name: null,
          detail: `${destDir}/report.pdf`,
          instant_dedup_hit: false,
        };
      },
      pullRemoteFile: async () => ({
        package_name: null,
        detail: "ok",
        instant_dedup_hit: false,
      }),
      pullRemoteDir: async () => ({ stagedPaths: [], totalBytes: 0, seq: 0 }),
    };

    const unique = resolveUniqueConflictName("report.pdf", ["report.pdf", "report (1)"]);
    assert.equal(unique.uniqueFileName, "report (2).pdf");
    assert.equal(unique.uniqueSubDirName, "report (2)");

    enqueueFileTransferTasks(
      [
        {
          kind: "upload_local",
          hostId: "host-a",
          hostName: "Host A",
          targetId: "disp-0",
          localPath: "/tmp/report.pdf",
          fileName: "report.pdf",
          sizeBytes: 512,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-policy",
          batchLabel: "Multi-Send (3 devices)",
          conflictPolicy: "skip",
        },
        {
          kind: "upload_local",
          hostId: "host-b",
          hostName: "Host B",
          targetId: "disp-0",
          localPath: "/tmp/report.pdf",
          fileName: "report.pdf",
          sizeBytes: 512,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-policy",
          batchLabel: "Multi-Send (3 devices)",
          conflictPolicy: "rename",
        },
        {
          kind: "upload_local",
          hostId: "host-c",
          hostName: "Host C",
          targetId: "disp-0",
          localPath: "/tmp/report.pdf",
          fileName: "report.pdf",
          sizeBytes: 512,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-policy",
          batchLabel: "Multi-Send (3 devices)",
          conflictPolicy: "overwrite",
        },
        {
          kind: "upload_local",
          hostId: "host-c",
          hostName: "Host C",
          targetId: "disp-0",
          localPath: "/tmp/second.pdf",
          fileName: "second.pdf",
          sizeBytes: 512,
          destDir: "@downloads/KukuShare",
          batchDestDir: "@downloads/KukuShare",
          batchId: "batch-policy",
          batchLabel: "Multi-Send (3 devices)",
          conflictPolicy: "overwrite",
        },
      ],
      hooks
    );

    registerBatchHostCleanup("batch-policy", "host-a", () => cleanedHosts.push("host-a"));
    registerBatchHostCleanup("batch-policy", "host-c", () => cleanedHosts.push("host-c"));

    await flushMicrotasks(10);

    // host-a was skipped (never uploaded), cleanup ran
    const jobA = getFileTransferJobsSnapshot().find((j) => j.hostId === "host-a")!;
    assert.equal(jobA.status, "done");
    assert.equal(jobA.skippedReason, "existing_skipped");
    assert.ok(cleanedHosts.includes("host-a"));
    assert.ok(!cleanedHosts.includes("host-c"));

    // host-b failed on first attempt after creating renamed subdir
    const jobB = getFileTransferJobsSnapshot().find((j) => j.hostId === "host-b")!;
    assert.equal(jobB.status, "error");
    assert.ok(createdDirs.includes("@downloads/KukuShare/report (2)"));

    // Cancel remaining in batch (host-c second queued file cancelled)
    const cancelled = cancelBatchTransfers("batch-policy");
    assert.ok(cancelled >= 1);
    hostCGate.resolve();
    await flushMicrotasks(10);
    assert.ok(cleanedHosts.includes("host-c"));

    // Retry only failed host-b
    const retried = retryFailedBatchTransfers("batch-policy", hooks, ["host-b"]);
    assert.equal(retried.jobIds.length, 1);
    await flushMicrotasks(10);

    const jobBRetried = getFileTransferJobsSnapshot().find((j) => j.id === retried.jobIds[0])!;
    assert.equal(jobBRetried.status, "done");
    assert.ok(
      pushedCalls.some(
        (c) => c.hostId === "host-b" && c.destDir === "@downloads/KukuShare/report (2)"
      )
    );
  });

  void it("resolves cross-OS batch destination paths and sanitizes custom subpaths", () => {
    assert.equal(sanitizeBatchCustomSubpath("..\\KukuShare\\deploy///v1:2"), "KukuShare/deploy/v12");
    assert.equal(resolveBatchDestDir("default", "", true), "@downloads/KukuShare");
    assert.equal(resolveBatchDestDir("default", "", false), "/sdcard/Download/KukuShare");
    assert.equal(resolveBatchDestDir("downloads", "", true), "@downloads");
    assert.equal(resolveBatchDestDir("downloads", "", false), "/sdcard/Download");
    assert.equal(resolveBatchDestDir("desktop", "", true), "@desktop");
    assert.equal(resolveBatchDestDir("desktop", "", false), "/sdcard/Download");
    assert.equal(resolveBatchDestDir("custom", "KukuShare\\deploy", true), "@downloads/KukuShare/deploy");
    assert.equal(
      resolveBatchDestDir("custom", "KukuShare\\deploy", false),
      "/sdcard/Download/KukuShare/deploy"
    );
    assert.equal(isDesktopBatchTarget({ hostPlatform: "Windows 11", nodeKind: "windows_desktop" }), true);
    assert.equal(isDesktopBatchTarget({ hostPlatform: "Android 14", nodeKind: "android_device" }), false);
  });
});
