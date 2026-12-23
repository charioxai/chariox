import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";

import { observeBrowserResources } from "./browser-controller-resources.mjs";

test("worker resource observation derives opaque identities from Chromium process/profile state", async () => {
  const files = new Map([
    ["/worker-proc/101/cmdline", "/usr/lib/chromium/chromium\0--user-data-dir=/home/slice/profile\0"],
    ["/worker-proc/102/cmdline", "/usr/lib/chromium/chromium\0--type=renderer\0--user-data-dir=/home/slice/profile\0"],
    ["/worker-proc/notes/cmdline", "not a process"],
  ]);
  const observed = await observeBrowserResources({
    procRoot: "/worker-proc",
    fileSystem: {
      readdir: async () => ["101", "102", "notes"],
      readFile: async (file) => files.get(file),
      realpath: async (file) => `/worker-real${file.slice("/home".length)}`,
      stat: async () => ({
        dev: 7,
        ino: 41,
        isDirectory: () => true,
      }),
    },
  });

  assert.deepEqual(observed.browser_ids, ["browser-pid-101"]);
  assert.deepEqual(observed.profile_ids, [
    `profile-sha256-${createHash("sha256")
      .update(["/worker-real/slice/profile", "7", "41"].join("\0"))
      .digest("hex")}`,
  ]);
});

test("worker resource observation fails closed when no main Chromium process is visible", async () => {
  await assert.rejects(
    observeBrowserResources({
      procRoot: "/worker-proc",
      fileSystem: {
        readdir: async () => ["101"],
        readFile: async () => "/usr/lib/chromium/chromium\0--type=renderer\0",
      },
    }),
    (error) => error.code === "browser_resource_inventory_invalid",
  );
});

// MP-08 / MP-10 / MP-11: actual Linux Chromium rewrites argv into one title.
test("joined Chromium titles preserve profile spaces and exclude renderer processes", async () => {
  const files = new Map([
    ["/worker-proc/101/cmdline", "/usr/lib/chromium/chromium --user-data-dir=/home/slice/Profile Data --remote-debugging-port=9222 --headless about:blank\0"],
    ["/worker-proc/102/cmdline", "/usr/lib/chromium/chromium --type=renderer --user-data-dir=/home/slice/Profile Data --no-sandbox\0"],
    ["/worker-proc/103/cmdline", "/usr/lib/chromium/chromium --type renderer --user-data-dir /home/slice/Profile Data --no-sandbox\0"],
  ]);
  const observed = await observeBrowserResources({
    procRoot: "/worker-proc",
    fileSystem: {
      readdir: async () => ["101", "102", "103"],
      readFile: async (file) => files.get(file),
      realpath: async (file) => {
        assert.equal(file, "/home/slice/Profile Data");
        return file;
      },
      stat: async () => ({ dev: 7, ino: 41, isDirectory: () => true }),
    },
  });
  assert.deepEqual(observed.browser_ids, ["browser-pid-101"]);
  assert.equal(observed.profile_ids.length, 1);
});

test("joined title accepts separate profile flag without interpreting shell syntax", async () => {
  const profile = "/home/slice/Profile $(literal) Data";
  const observed = await observeBrowserResources({
    procRoot: "/worker-proc",
    fileSystem: {
      readdir: async () => ["101"],
      readFile: async () => `/usr/lib/chromium/chromium --user-data-dir ${profile} --headless\0`,
      realpath: async (file) => {
        assert.equal(file, profile);
        return file;
      },
      stat: async () => ({ dev: 7, ino: 41, isDirectory: () => true }),
    },
  });
  assert.deepEqual(observed.browser_ids, ["browser-pid-101"]);
});

test("Row 1449: profile flag parsing rejects missing value before another flag and honors last --user-data-dir flag", async () => {
  await assert.rejects(
    observeBrowserResources({
      procRoot: "/worker-proc",
      fileSystem: {
        readdir: async () => ["101"],
        readFile: async () => "/usr/lib/chromium/chromium\0--user-data-dir\0--headless\0",
        realpath: async () => assert.fail("must not treat --headless as a profile path"),
        stat: async () => ({ dev: 1, ino: 1, isDirectory: () => true }),
      },
    }),
    (error) => error.code === "browser_resource_inventory_invalid" && /omitted --user-data-dir/.test(error.message),
  );

  const seenPaths = [];
  const observed = await observeBrowserResources({
    procRoot: "/worker-proc",
    fileSystem: {
      readdir: async () => ["101"],
      readFile: async () => "/usr/lib/chromium/chromium\0--user-data-dir=\0--user-data-dir=/home/slice/first\0--user-data-dir=/home/slice/final\0",
      realpath: async (file) => { seenPaths.push(file); return file; },
      stat: async () => ({ dev: 9, ino: 99, isDirectory: () => true }),
    },
  });
  assert.deepEqual(seenPaths, ["/home/slice/final"]);
  assert.deepEqual(observed.browser_ids, ["browser-pid-101"]);
});
