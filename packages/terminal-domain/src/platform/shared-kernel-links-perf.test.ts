// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelEventRecord, KernelId, KernelLink } from "./kernel-link.js"
import { shareKernelLinks } from "./shared-kernel-links.js"

test("shareKernelLinks avoids Object.keys() on send and [...watched].find() on every terminal_output chunk", async () => {
  const eventHandlers = new Set<(event: KernelEventRecord, source?: { readonly attachmentId: string }) => void>()
  let pageTerminalAttachmentId = ""
  const fakeUnderlying: KernelLink = {
    kernelId: "k-perf" as KernelId,
    send: async <T>(req: Record<string, unknown>): Promise<T> => {
      if ("AttachToSession" in req) {
        pageTerminalAttachmentId = "att-page-terminal"
        return { SessionAttached: { attachment: { id: pageTerminalAttachmentId } } } as T
      }
      return { Ok: true } as T
    },
    onEvent: (handler) => {
      eventHandlers.add(handler)
      return () => eventHandlers.delete(handler)
    },
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    status: () => ({ state: "ready", protocol: 1025 }),
    onStatus: () => () => {},
    close: async () => {},
  }

  const shared = shareKernelLinks(() => fakeUnderlying, {
    quietMs: 60_000,
    answerMs: 5_000,
    tickMs: 60_000,
    now: () => 1000,
    every: () => () => {},
  })

  const lease = shared("k-perf" as KernelId)
  const received: string[] = []
  lease.onEvent((event, source) => {
    if (event.event === "terminal_output" && source) received.push(source.attachmentId)
  })
  await lease.watchSession("room-1", "att-view-1", { terminalOutput: true })
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.equal(pageTerminalAttachmentId, "att-page-terminal")

  const origKeys = Object.keys
  const origFind = Array.prototype.find
  let keysCalls = 0
  let findCalls = 0
  Object.keys = ((obj: object) => {
    keysCalls += 1
    return origKeys(obj)
  }) as typeof Object.keys
  Array.prototype.find = function findWrap<T>(this: T[], cb: (v: T, i: number, a: T[]) => unknown, thisArg?: unknown): T | undefined {
    findCalls += 1
    return origFind.call(this, cb, thisArg) as T | undefined
  } as typeof Array.prototype.find

  try {
    for (let i = 0; i < 10; i += 1) {
      await lease.send({ GetDaemonHealth: null })
    }
    for (let i = 0; i < 20; i += 1) {
      for (const fn of eventHandlers) {
        fn({ event: "terminal_output" } as KernelEventRecord, { attachmentId: pageTerminalAttachmentId })
      }
    }
    assert.equal(received.length, 20)
    assert.equal(received[0], "att-view-1")
    assert.equal(keysCalls, 0, "sharedSend must read the request key without Object.keys() allocations")
    assert.equal(findCalls, 0, "terminal_output fan-out must not allocate [...watched].find() per chunk")
  } finally {
    Object.keys = origKeys
    Array.prototype.find = origFind
    await lease.close()
  }
})
