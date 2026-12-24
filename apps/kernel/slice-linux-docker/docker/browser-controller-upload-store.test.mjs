import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { chmod, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { once } from "node:events";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { BrowserUploadStaging } from "./browser-controller-upload-staging.mjs";
import { BrowserFileTransferError } from "./browser-controller-files.mjs";
import { publicUploadFailure } from "./kernel-browser-upload.mjs";

async function privateDirectory(t) {
  const directory = await realpath(await mkdtemp(path.join(tmpdir(), "chariox-upload-store-")));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return directory;
}

for (const suite of ["test_browser_upload_store.py", "test_browser_upload_retirement_markers.py"]) {
test(`upload lifetime safety: ${suite}`, () => {
  const result = spawnSync("python3", [fileURLToPath(new URL(`./${suite}`, import.meta.url))], {
    encoding: "utf8",
    timeout: 10_000,
    maxBuffer: 1024 * 1024,
    env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" },
  });
  assert.ifError(result.error);
  assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
  assert.match(result.stderr, /\bOK\b/);
});
}

// Row 1795: on a busy machine the lock or the helper itself comes late.
test("booking upload space waits for a lock that is held for longer than a second", async t => {
  const root = await privateDirectory(t);
  const holder = spawn("python3", ["-c", "import fcntl,sys,time; f=open(sys.argv[1],'w'); fcntl.flock(f,fcntl.LOCK_EX); print('held',flush=True); time.sleep(2.5)", path.join(root, "quota.lock")], { stdio: ["ignore", "pipe", "inherit"] });
  t.after(() => holder.kill("SIGKILL"));
  await once(holder.stdout, "data");
  await chmod(path.join(root, "quota.lock"), 0o600);
  assert.equal(await new BrowserUploadStaging({ root }).transaction({ action: "reap" }), root);
});

test("a lock that stays held says that the machine is busy, not that storage is broken", async t => {
  const root = await privateDirectory(t), bin = await privateDirectory(t), before = process.env.PATH;
  await writeFile(path.join(bin, "python3"), "#!/bin/sh\necho 'upload staging transaction failed: BlockingIOError: [Errno 11]' >&2\nexit 1\n", { mode: 0o755 });
  process.env.PATH = `${bin}:${before}`;
  t.after(() => { process.env.PATH = before; });
  const error = await new BrowserUploadStaging({ root }).transaction({ action: "reap" }).then(() => null, value => value);
  assert.equal(error.code, "browser_upload_staging_unavailable");
  assert.deepEqual(publicUploadFailure(new BrowserFileTransferError(error.code, error.message)),
    { code: "browser_upload_staging_unavailable", message: "the machine is too busy to take the file; try again" });
});
