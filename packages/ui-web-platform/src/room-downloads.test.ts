// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { openRoomDownloads, type RoomDownload } from "./room-downloads.js"

const kernelId = "kernel-dl-1" as KernelId

test("openRoomDownloads cancels retry backoff timer promptly on close()", async () => {
  let closeCalls = 0
  let attempts = 0
  const nav = {
    openViewLink() {
      return {
        async send() {
          attempts += 1
          throw new Error("transient transport failure")
        },
        async close() { closeCalls += 1 },
      }
    },
  } as unknown as Navigator

  const handle = openRoomDownloads(nav, kernelId, "room-1", () => {})
  // Allow first send() to reject and enter the 1000 ms retry timer.
  await new Promise(r => setTimeout(r, 15))
  assert.equal(attempts, 1)

  const t0 = Date.now()
  handle.close()
  await handle.watching
  const elapsed = Date.now() - t0

  assert.ok(elapsed < 250, `watching must settle immediately on close(), took ${elapsed}ms`)
  assert.equal(closeCalls, 1)
})

test("openRoomDownloads skips empty diff notifications and isolates throwing show() without replaying", async () => {
  const d1: RoomDownload = { download_id: "d1", name: "a.pdf", path: "/tmp/a.pdf" }
  const d2: RoomDownload = { download_id: "d2", name: "b.pdf", path: "/tmp/b.pdf" }
  const replies = [
    { revision: "r1", downloads: [d1] },
    // Revision advances with d1 removed -> no newly added downloads, show() must not be called.
    { revision: "r2", downloads: [] },
    // Revision advances with d2 added -> show([d2]) throws, yet previous advances so next poll uses after="r3".
    { revision: "r3", downloads: [d2] },
  ]
  const afterSeen: string[] = []
  const shown: (readonly RoomDownload[])[] = []
  let handle!: ReturnType<typeof openRoomDownloads>

  const nav = {
    openViewLink() {
      return {
        async send(req: { KernelBrowser?: { command?: { after?: string } } }) {
          afterSeen.push(req.KernelBrowser?.command?.after ?? "")
          const next = replies.shift()
          if (!next) {
            handle.close()
            return { KernelBrowser: { result: { revision: "r3", downloads: [d2] } } }
          }
          return { KernelBrowser: { result: next } }
        },
        async close() {},
      }
    },
  } as unknown as Navigator

  handle = openRoomDownloads(nav, kernelId, "room-1", batch => {
    shown.push(batch)
    throw new Error("viewer callback boom")
  })
  await handle.watching

  assert.deepEqual(shown, [[d2]], "only genuinely added download batches trigger show()")
  assert.deepEqual(afterSeen, ["", "r1", "r2", "r3"], "revision must advance even when show() throws")
})
