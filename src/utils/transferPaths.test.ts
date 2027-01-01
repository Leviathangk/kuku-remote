import type { FileTransferJob } from "../types/remote.ts";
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
