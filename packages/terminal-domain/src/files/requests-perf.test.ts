// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import {
  parseDirectory,
  parseRestored,
  parseTransfers,
  parseTrashed,
  restoreRequest,
  transferFinished,
} from "./requests.js"

const k1 = "k1" as KernelId

test("files/requests avoids per-entry includes and map allocations", () => {
  let includesCalls = 0
  let mapCalls = 0
  const origIncludes = Array.prototype.includes
  const origMap = Array.prototype.map

  Array.prototype.includes = function (this: unknown[], ...args: Parameters<Array<unknown>["includes"]>) {
    includesCalls += 1
    return origIncludes.apply(this, args)
  }
  Array.prototype.map = function <U>(this: unknown[], ...args: Parameters<Array<unknown>["map"]>): U[] {
    mapCalls += 1
    return origMap.apply(this, args) as U[]
  }

  try {
    const dir = parseDirectory({
      KernelDirectoryListed: {
        path: "/home/alice",
        truncated: false,
        entries: [
          { name: "a.txt", kind: "file", size: 12, modified_ms: 1000, revision: "r1", mode: 0o644 },
          { name: "link", kind: "symlink", target_kind: "directory", size: 0, modified_ms: null, revision: "r2", mode: 0o777 },
        ],
      },
    })
    assert.equal(dir.entries.length, 2)
    assert.equal(dir.entries[0]!.path, "/home/alice/a.txt")
    assert.equal(dir.entries[1]!.kind, "directory")

    const trashed = parseTrashed({
      KernelFilesTrashed: {
        trashed: [{ path: "/a", trash_path: "/trash/a" }],
        failed: [{ path: "/b", message: "busy" }],
      },
    })
    assert.equal(trashed.trashed.length, 1)
    assert.equal(trashed.failed.length, 1)

    const restored = parseRestored({
      KernelTrashRestored: {
        restored: ["/a"],
        failed: [],
      },
    })
    assert.deepEqual(restored.restored, ["/a"])

    const req = restoreRequest(trashed.trashed) as { RestoreKernelTrash: { items: Array<{ path: string; trash_path: string }> } }
    assert.equal(req.RestoreKernelTrash.items[0]!.trash_path, "/trash/a")

    const jobs = parseTransfers(k1, {
      FileTransfers: {
        jobs: [
          { job_id: "j1", state: "copying", source: { kernel: null, path: "/x" }, destination: "/y", started_ms: 100 },
          { job_id: "j2", state: "done", source: { kernel: "k2", path: "/z" }, destination: "/w", started_ms: 200 },
        ],
      },
    })
    assert.equal(jobs[0]!.jobId, "j2")
    assert.equal(transferFinished(jobs[0]!), true)
    assert.equal(transferFinished(jobs[1]!), false)
  } finally {
    Array.prototype.includes = origIncludes
    Array.prototype.map = origMap
  }

  assert.equal(includesCalls, 0, "files/requests must avoid Array.prototype.includes allocations")
  assert.equal(mapCalls, 0, "files/requests must avoid Array.prototype.map allocations")
})
