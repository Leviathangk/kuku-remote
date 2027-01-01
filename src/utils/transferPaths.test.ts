import type { FileTransferJob } from "../types/remote.ts";
import { isUnknownTauriCommandError, localizeRemoteError } from "./errorLocalizer.ts";
import { canRevealLocalTransferLocation, getTransferLocation } from "./transferLocation.ts";
import { buildFolderUploadTasks, transferLocalTarget } from "./transferPaths.ts";

const testModule: string = "node:test";
const assertModule: string = "node:assert/strict";
const { test } = await import(testModule);
const { default: assert } = await import(assertModule);

const upload: FileTransferJob = {
  id: "upload",
  direction: "upload",
  fileName: "démo.zip",
  fromPath: "D:\\Project files\\A\\démo.zip",
  toPath: "E:\\Shared\\Assets",
  sizeBytes: 128,
  status: "running",
};

void test("reveal always uses the controller's original file or actual saved path", () => {
  assert.deepEqual(transferLocalTarget(upload), {
    directory: "D:\\Project files\\A",
    file: upload.fromPath,
  });
  const download: FileTransferJob = {
    ...upload, direction: "download", fromPath: "/docs/démo.zip", toPath: "C:\\Inbox\\B",
  };
  for (const status of ["running", "paused", "cancelled", "error"] as const) {
    assert.deepEqual(transferLocalTarget({ ...download, status, detail: "/remote/error" }), {
      directory: download.toPath, file: "",
    });
  }
  const saved = "C:\\Inbox\\B\\démo (1).zip";
  assert.deepEqual(transferLocalTarget({ ...download, status: "done", localPath: saved }), {
    directory: download.toPath, file: saved,
  });
});

void test("handle root directories, network shares and browser files without paths", () => {
  for (const [fromPath, directory] of [
    ["C:\\file.zip", "C:\\"], ["/file.zip", "/"], ["/tmp/a\\b", "/tmp"],
    ["\\\\server\\share\\file.zip", "\\\\server\\share"], ["file.zip", ""], ["@drives", ""],
  ]) {
    assert.equal(transferLocalTarget({ ...upload, fromPath }).directory, directory);
  }
});

void test("two sends of the same folder have independent controls and include empty directories", () => {
  const source = {
    hostId: "peer", targetId: "desktop", folderName: "docs", folderPath: "/A/docs", destDir: "/B/",
  };
  const entries = [
    { fileName: "empty", localPath: "/A/docs/empty", relativePath: "docs/empty", sizeBytes: 0, isDir: true },
    { fileName: "a.txt", localPath: "/A/docs/sub/a.txt", relativePath: "docs\\sub\\a.txt", sizeBytes: 1 },
  ];
  const [dir, file] = buildFolderUploadTasks(source, entries);
  assert.ok(dir.folderId);
  assert.equal(dir.folderId, file.folderId);
  assert.notEqual(dir.folderId, buildFolderUploadTasks(source, entries)[0].folderId);
  assert.equal(dir.kind === "create_remote_dir" && dir.remoteDir, "/B/docs/empty");
  assert.equal(file.kind === "upload_local" && file.destDir, "/B/docs/sub");
  assert.equal(file.folderPath, source.folderPath);
});

void test("upload_commit transient transport errors localize to transferQueue.commitUnknown", () => {
  const t = (key: string) => key;
  for (const reason of [
    "remote RPC timed out",
    "timeout waiting for ack",
    "early eof",
    "connection aborted by peer",
    "not connected",
    "connection reset by peer",
    "broken pipe",
    "remote connection closed",
    "peer disconnected",
  ]) {
    assert.equal(
      localizeRemoteError(`upload_commit: ${reason}`, t),
      "transferQueue.commitUnknown",
      `expected commitUnknown for: ${reason}`
    );
  }
  assert.equal(
    localizeRemoteError("upload_commit: disk quota exceeded", t),
    "disk quota exceeded"
  );
});

void test("canRevealLocalTransferLocation and getTransferLocation gate desktop-only local folder reveal", () => {
  const g = globalThis as Record<string, unknown>;
  const origWindowDesc = Object.getOwnPropertyDescriptor(globalThis, "window");
  const origNavDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");

  const setGlobals = (win: unknown, nav: unknown) => {
    if (win === undefined) {
      delete g.window;
    } else {
      Object.defineProperty(globalThis, "window", {
        value: win,
        configurable: true,
        writable: true,
      });
    }
    if (nav === undefined) {
      delete g.navigator;
    } else {
      Object.defineProperty(globalThis, "navigator", {
        value: nav,
        configurable: true,
        writable: true,
      });
    }
  };

  try {
    // Non-native / Node (no window)
    setGlobals(undefined, undefined);
    assert.equal(canRevealLocalTransferLocation(), false);
    assert.equal(getTransferLocation(upload), "");

    // Web Remote desktop browser (window present, no __TAURI_INTERNALS__)
    setGlobals({}, { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", maxTouchPoints: 0 });
    assert.equal(canRevealLocalTransferLocation(), false);
    assert.equal(getTransferLocation(upload), "");

    // HarmonyOS shell
    setGlobals(
      { __KUKU_OHOS__: {} },
      { userAgent: "Mozilla/5.0 (OpenHarmony)", maxTouchPoints: 0 }
    );
    assert.equal(canRevealLocalTransferLocation(), false);
    assert.equal(getTransferLocation(upload), "");

    // Native Android shell
    setGlobals(
      { __TAURI_INTERNALS__: {}, __KUKU_ANDROID_UI__: {} },
      { userAgent: "Mozilla/5.0 (Linux; Android 14)", maxTouchPoints: 5 }
    );
    assert.equal(canRevealLocalTransferLocation(), false);
    assert.equal(getTransferLocation(upload), "");

    // Native iOS shell
    setGlobals(
      { __TAURI_INTERNALS__: {} },
      { userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)", maxTouchPoints: 5 }
    );
    assert.equal(canRevealLocalTransferLocation(), false);
    assert.equal(getTransferLocation(upload), "");

    // Native desktop Tauri shell
    setGlobals(
      { __TAURI_INTERNALS__: {} },
      { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", maxTouchPoints: 0 }
    );
    assert.equal(canRevealLocalTransferLocation(), true);
    assert.equal(getTransferLocation(upload), "D:\\Project files\\A");
  } finally {
    if (origWindowDesc) Object.defineProperty(globalThis, "window", origWindowDesc);
    else delete g.window;
    if (origNavDesc) Object.defineProperty(globalThis, "navigator", origNavDesc);
    else delete g.navigator;
  }
});

void test("isUnknownTauriCommandError matches missing L1 hot-UI Tauri commands without false positives", () => {
  assert.equal(
    isUnknownTauriCommandError("Command discard_staged_file not found", "discard_staged_file"),
    true
  );
  assert.equal(
    isUnknownTauriCommandError(
      new Error("command control_file_transfer not found"),
      "control_file_transfer"
    ),
    true
  );
  assert.equal(
    isUnknownTauriCommandError("unknown command control_file_transfer", "control_file_transfer"),
    true
  );
  assert.equal(
    isUnknownTauriCommandError(
      "unknown command: file_transfer_capabilities",
      "file_transfer_capabilities"
    ),
    true
  );
  assert.equal(
    isUnknownTauriCommandError("file_transfer_capabilities not found", "file_transfer_capabilities"),
    true
  );
  // Must not falsely match another command or an ordinary file-not-found runtime error.
  assert.equal(
    isUnknownTauriCommandError("Command other_command not found", "discard_staged_file"),
    false
  );
  assert.equal(
    isUnknownTauriCommandError(
      "discard_staged_file: /tmp/foo not found",
      "discard_staged_file"
    ),
    false
  );
  assert.equal(
    isUnknownTauriCommandError("permission denied", "control_file_transfer"),
    false
  );
});
