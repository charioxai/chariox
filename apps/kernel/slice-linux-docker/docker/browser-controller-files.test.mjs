import assert from "node:assert/strict";
import test from "node:test";

import {
  configureBrowserDownloads,
  cancelBrowserDownload,
  uploadBrowserFiles as productionUploadBrowserFiles,
} from "./browser-controller-files.mjs";

// These fake-FS cases exercise CDP policy. Real byte binding is covered by
// browser-controller-upload-binding.test.mjs using the production stager.
const uploadBrowserFiles = options => productionUploadBrowserFiles({ ...options,
  stageUploads: async ({ files }) => ({ files, markExposed() {}, async discard() {} }) });

test("download cancellation only targets observed downloads in the current browser generation", async () => {
  const calls = [];
  const connection = { send: async (method, params) => { calls.push({ method, params }); return {}; } };
  const options = { connection, browserGeneration: 2, requestedBrowserGeneration: 2, guid: "download-a", targetsByDownload: new Map([["download-a", "tab-a"]]) };
  for (const overrides of [
    { guid: "" }, { guid: "../private" }, { guid: "x".repeat(129) },
    { requestedBrowserGeneration: 0 }, { requestedBrowserGeneration: 1 },
    { guid: "unobserved" },
  ]) {
    await assert.rejects(cancelBrowserDownload({ ...options, ...overrides }));
    assert.equal(calls.length, 0);
  }
  assert.deepEqual(await cancelBrowserDownload(options), {
    browser_generation: 2, guid: "download-a", cancellation_requested: true,
  });
  assert.deepEqual(calls, [{ method: "Browser.cancelDownload", params: { guid: "download-a" } }]);
  assert.equal(options.targetsByDownload.get("download-a"), "tab-a", "terminal progress, not the command acknowledgement, releases ownership");
  await assert.rejects(cancelBrowserDownload({ ...options, connection: { send: async () => { throw new Error("disconnected"); } } }), /disconnected/);
});

test("downloads use one configured private directory and GUID filenames", async () => {
  const connection = new FakeFileConnection();
  const fileSystem = new FakeFileSystem({
    "/safe/downloads": { realpath: "/safe/downloads", type: "directory" },
  });

  const result = await configureBrowserDownloads({
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    downloadDirectory: "/safe/downloads",
    fileSystem,
  });

  assert.deepEqual(result, {
    target_id: "target-a",
    document_id: "loader-a",
    enabled: true,
  });
  assert.deepEqual(
    connection.calls.find((call) => call.method === "Browser.setDownloadBehavior"),
    {
      method: "Browser.setDownloadBehavior",
      params: {
        behavior: "allowAndName",
        downloadPath: "/safe/downloads",
        eventsEnabled: true,
      },
      sessionId: undefined,
    },
  );
  assert.deepEqual(fileSystem.created, ["/safe/downloads"]);
});

test("downloads fail closed before changing browser policy when storage headroom is low", async () => {
  const connection = new FakeFileConnection();
  const fileSystem = new FakeFileSystem({
    "/safe/downloads": { realpath: "/safe/downloads", type: "directory" },
  });
  fileSystem.availableBytes = 128 * 1024 * 1024;

  await assert.rejects(configureBrowserDownloads({
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    downloadDirectory: "/safe/downloads",
    minimumFreeBytes: 256 * 1024 * 1024,
    fileSystem,
  }), (error) => error.code === "browser_download_low_disk");
  assert.equal(
    connection.calls.some((call) => call.method === "Browser.setDownloadBehavior"),
    false,
  );
});

test("downloads fail closed when storage capacity cannot be measured safely", async () => {
  for (const statfs of [
    async () => { throw Object.assign(new Error("unavailable"), { code: "EIO" }); },
    async () => ({ bavail: Number.NaN, bsize: 1 }),
    async () => ({ bavail: -1n, bsize: 1n }),
  ]) {
    const connection = new FakeFileConnection();
    const fileSystem = new FakeFileSystem({
      "/safe/downloads": { realpath: "/safe/downloads", type: "directory" },
    });
    fileSystem.statfs = statfs;

    await assert.rejects(configureBrowserDownloads({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      downloadDirectory: "/safe/downloads",
      fileSystem,
    }), (error) => error.code === "browser_download_unavailable");
    assert.equal(
      connection.calls.some((call) => call.method === "Browser.setDownloadBehavior"),
      false,
    );
  }
});

test("downloads recheck the document after directory setup before changing browser policy", async () => {
  const connection = new FakeFileConnection();
  const fileSystem = new FakeFileSystem({
    "/safe/downloads": { realpath: "/safe/downloads", type: "directory" },
  });
  const inspect = fileSystem.stat.bind(fileSystem);
  fileSystem.stat = async (path) => {
    const metadata = await inspect(path);
    connection.loaderId = "loader-b";
    return metadata;
  };
  await assert.rejects(configureBrowserDownloads({
    connection, sessionId: "session-a", targetId: "target-a", documentId: "loader-a",
    downloadDirectory: "/safe/downloads", fileSystem,
  }), (error) => error.code === "stale_document_reference");
  assert.equal(connection.calls.some((call) => call.method === "Browser.setDownloadBehavior"), false);
});

test("uploads resolve regular files inside configured roots without returning paths", async () => {
  const connection = new FakeFileConnection();
  const fileSystem = new FakeFileSystem({
    "/safe/uploads": { realpath: "/safe/uploads", type: "directory" },
    "/safe/uploads/report.txt": {
      realpath: "/safe/uploads/report.txt",
      type: "file",
      size: 12,
    },
  });

  const result = await uploadBrowserFiles({
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    nodeRef: "backend:103",
    filePaths: ["/safe/uploads/report.txt"],
    uploadRoots: ["/safe/uploads"],
    fileSystem,
  });

  assert.deepEqual(result, {
    target_id: "target-a",
    document_id: "loader-a",
    file_count: 1,
    total_bytes: 12,
  });
  assert.deepEqual(
    connection.calls.find((call) => call.method === "DOM.setFileInputFiles"),
    {
      method: "DOM.setFileInputFiles",
      params: {
        objectId: "file-object",
        files: ["/safe/uploads/report.txt"],
      },
      sessionId: "session-a",
    },
  );
  assert.equal(JSON.stringify(result).includes("/safe"), false);
  assert.deepEqual(connection.calls.find((call) => call.method === "DOM.resolveNode"), {
    method: "DOM.resolveNode", params: { backendNodeId: 103 }, sessionId: "session-a",
  });
  assert.deepEqual(connection.calls.at(-1), {
    method: "Runtime.releaseObject", params: { objectId: "file-object" }, sessionId: "session-a",
  });
});

for (const failure of ["detached", "exception", "set-files-failed"]) {
test(`upload ${failure} releases its resolved object without reporting success`, async () => {
  const connection = new FakeFileConnection();
  connection.failure = failure;
  const fileSystem = new FakeFileSystem({
    "/safe/uploads": { realpath: "/safe/uploads", type: "directory" },
    "/safe/uploads/report.txt": { realpath: "/safe/uploads/report.txt", type: "file", size: 12 },
  });
  await assert.rejects(uploadBrowserFiles({
    connection, sessionId: "session-a", targetId: "target-a", documentId: "loader-a",
    nodeRef: "backend:103", filePaths: ["/safe/uploads/report.txt"], uploadRoots: ["/safe/uploads"], fileSystem,
  }), (error) => error.code === (failure === "invalid" ? "browser_upload_invalid" : "stale_element_reference"));
  assert.equal(connection.calls.filter((call) => call.method === "DOM.setFileInputFiles").length, failure === "set-files-failed" ? 1 : 0);
  assert.deepEqual(connection.calls.at(-1), {
    method: "Runtime.releaseObject", params: { objectId: "file-object" }, sessionId: "session-a",
  });
});
}

test("file transfer rejects stale documents, unsafe roots, and oversized sets", async () => {
  const connection = new FakeFileConnection();
  const fileSystem = new FakeFileSystem({
    "/safe/uploads": { realpath: "/safe/uploads", type: "directory" },
    "/safe/uploads/link.txt": {
      realpath: "/outside/secret.txt",
      type: "file",
      size: 1,
    },
  });

  await assert.rejects(
    uploadBrowserFiles({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      nodeRef: "backend:103",
      filePaths: ["/safe/uploads/link.txt"],
      uploadRoots: ["/safe/uploads"],
      fileSystem,
    }),
    (error) => error.code === "browser_upload_denied",
  );

  await assert.rejects(
    uploadBrowserFiles({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      nodeRef: "backend:103",
      filePaths: Array.from({ length: 21 }, (_, index) => `/safe/uploads/${index}`),
      uploadRoots: ["/safe/uploads"],
      fileSystem,
    }),
    (error) => error.code === "browser_upload_invalid",
  );

  connection.loaderId = "loader-b";
  await assert.rejects(
    configureBrowserDownloads({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      downloadDirectory: "/safe/downloads",
      fileSystem,
    }),
    (error) => error.code === "stale_document_reference",
  );
});

class FakeFileConnection {
  constructor() {
    this.calls = [];
    this.loaderId = "loader-a";
  }

  async send(method, params = {}, sessionId) {
    this.calls.push({ method, params, sessionId });
    if (method === "Page.getFrameTree") {
      return { frameTree: { frame: { loaderId: this.loaderId } } };
    }
    if (method === "DOM.resolveNode") return { object: { objectId: "file-object" } };
    if (method === "Runtime.callFunctionOn") {
      if (this.failure === "exception") return { exceptionDetails: {} };
      return { result: { value: ["detached", "invalid"].includes(this.failure) ? this.failure : "file" } };
    }
    if (method === "DOM.setFileInputFiles" && this.failure === "set-files-failed") {
      throw Object.assign(new Error("input was destroyed"), { code: "browser_cdp_command_failed" });
    }
    if (method === "Runtime.releaseObject") return {};
    if (method === "Browser.setDownloadBehavior" || method === "DOM.setFileInputFiles") {
      return {};
    }
    throw new Error(`unexpected CDP method ${method}`);
  }
}

class FakeFileSystem {
  constructor(entries) {
    this.entries = entries;
    this.created = [];
  }

  async mkdir(path) {
    this.created.push(path);
  }

  async realpath(path) {
    const entry = this.entries[path];
    if (!entry) throw Object.assign(new Error("not found"), { code: "ENOENT" });
    return entry.realpath;
  }

  async stat(path) {
    const entry = Object.values(this.entries).find((candidate) => candidate.realpath === path);
    if (!entry) throw Object.assign(new Error("not found"), { code: "ENOENT" });
    return {
      size: entry.size ?? 0,
      isFile: () => entry.type === "file",
      isDirectory: () => entry.type === "directory",
    };
  }

  async statfs() {
    return { bavail: this.availableBytes ?? 1024 * 1024 * 1024, bsize: 1 };
  }
}

test("Row 1449: uploadBrowserFiles aborts immediately during chooser wait even when abort fires before chooserWait is assigned", async () => {
  const controller = new AbortController();
  let chooserCancelled = 0;
  let rejectChooser;
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "frame-1", loaderId: "loader-a" } } };
      if (method === "DOM.resolveNode") return { object: { objectId: "btn-obj" } };
      if (method === "Runtime.callFunctionOn") {
        // First call inspects file input (returns "invalid" -> chooser button path); second call gets owningDocument.
        if (!this._inspected) { this._inspected = true; return { result: { value: "invalid" } }; }
        return { result: { objectId: "doc-obj" } };
      }
      if (method === "DOM.describeNode") return { node: { backendNodeId: 77 } };
      if (method === "DOMSnapshot.captureSnapshot") {
        return { strings: ["frame-1"], documents: [{ frameId: 0, nodes: { backendNodeId: [77] } }] };
      }
      if (method === "Runtime.releaseObject" || method === "Page.setInterceptFileChooserDialog") return {};
      throw new Error(`unexpected ${method}`);
    },
    waitForEvent() {
      const promise = new Promise((_resolve, reject) => { rejectChooser = reject; });
      return {
        promise,
        cancel() {
          chooserCancelled += 1;
          rejectChooser(Object.assign(new Error("cancelled"), { code: "browser_cdp_event_cancelled" }));
        },
      };
    },
  };
  const fileSystem = new FakeFileSystem({
    "/safe": { realpath: "/safe", type: "directory" },
    "/safe/a.txt": { realpath: "/safe/a.txt", type: "file", size: 4 },
  });

  // Case 1: abort fires inside clickChooser BEFORE withInput creates chooserWait -> must not hang 5 s waiting on chooserWait.
  let unhandled = null;
  const onUnhandled = err => { unhandled = err; };
  process.on("unhandledRejection", onUnhandled);
  try {
    const started = performance.now();
    await assert.rejects(
      uploadBrowserFiles({
        connection,
        sessionId: "s1",
        targetId: "t1",
        documentId: "loader-a",
        nodeRef: "backend:10",
        filePaths: ["/safe/a.txt"],
        uploadRoots: ["/safe"],
        fileSystem,
        signal: controller.signal,
        clickChooser: async ({ withInput }) => {
          // Abort fires BEFORE withInput registers chooserWait, then clickChooser finishes normally.
          controller.abort();
          await withInput(async () => {});
        },
      }),
      { code: "browser_action_cancelled" },
    );
    const elapsed = performance.now() - started;
    await new Promise(r => setImmediate(r));
    assert.equal(unhandled, null, "no unhandled rejection from cancelled chooserWait");
    assert.ok(chooserCancelled >= 1, "chooserWait was cancelled");
    assert.ok(elapsed < 500, `aborted chooser upload exited immediately (${elapsed.toFixed(1)} ms)`);
  } finally {
    process.off("unhandledRejection", onUnhandled);
  }
});

test("Row 1449: uploadBrowserFiles checks AbortSignal between file stat calls", async () => {
  const controller = new AbortController();
  const connection = new FakeFileConnection();
  let realpathCalls = 0;
  const fileSystem = {
    async realpath(p) {
      realpathCalls += 1;
      if (p === "/safe/a.txt") controller.abort();
      return p;
    },
    async stat(p) {
      return { size: 4, isFile: () => p !== "/safe", isDirectory: () => p === "/safe" };
    },
  };
  await assert.rejects(
    uploadBrowserFiles({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "loader-a",
      nodeRef: "backend:10",
      filePaths: ["/safe/a.txt", "/safe/b.txt", "/safe/c.txt"],
      uploadRoots: ["/safe"],
      fileSystem,
      signal: controller.signal,
    }),
    { code: "browser_action_cancelled" },
  );
  // 1 root + 1 first file = 2; must stop before stat'ing b.txt and c.txt.
  assert.equal(realpathCalls, 2, "stops resolving remaining upload paths after abort");
});
