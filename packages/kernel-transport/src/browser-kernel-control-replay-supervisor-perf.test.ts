// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelControlReplaySupervisor } from "./browser-kernel-control-replay-supervisor.js"

test("BrowserKernelControlReplaySupervisor avoids Array.filter when tracking interrupted requests", async () => {
  let scheduled: (() => void) | null = null
  const pending = ["req-1", "req-2"]
  const replayedSets: string[][] = []

  const supervisor = new BrowserKernelControlReplaySupervisor({
    pendingControlRequestCount: () => pending.length,
    pendingControlRequestIds: () => pending,
    replayPendingControlRequests: async ids => {
      replayedSets.push([...ids])
      pending.length = 0
      return ids.size
    },
    safeRelayTarget: () => ({ daemon_id: "k1" }),
    logTransport: () => {},
    timer: {
      setTimeout: fn => { scheduled = fn; return 1 },
      clearTimeout: () => { scheduled = null },
    },
    random: () => 0,
  })

  const originalFilter = Array.prototype.filter
  let filterCalls = 0
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter

  try {
    supervisor.schedule("socket closed")
    assert.ok(scheduled)
    const run = scheduled as () => void
    scheduled = null
    run()
    await Promise.resolve()
    await Promise.resolve()

    assert.deepEqual(replayedSets, [["req-1", "req-2"]])
    assert.equal(filterCalls, 0)
  } finally {
    Array.prototype.filter = originalFilter
    supervisor.clear()
  }
})
