// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BandKeyOutbox } from "./band-key-outbox.js"

test("BandKeyOutbox skips clock reads and splice allocations when empty and avoids split() when re-aiming", () => {
  let nowCalls = 0
  const outbox = new BandKeyOutbox({
    now: () => {
      nowCalls += 1
      return 1000
    },
    maxAgeMs: 15_000,
    max: 16,
    pointerMaxAgeMs: 2000,
  })

  const origSplice = Array.prototype.splice
  let spliceCalls = 0
  Array.prototype.splice = function spliceWrapper<T>(this: T[], start: number, deleteCount?: number, ...items: T[]): T[] {
    spliceCalls += 1
    return origSplice.apply(this, arguments as unknown as [number, number, ...T[]])
  } as typeof Array.prototype.splice

  try {
    for (let i = 0; i < 20; i += 1) {
      assert.equal(outbox.pending, false)
    }
    assert.equal(nowCalls, 0, "checking pending on an empty outbox must not call now()")
    assert.equal(spliceCalls, 0, "checking pending on an empty outbox must not call splice()")
  } finally {
    Array.prototype.splice = origSplice
  }

  // Re-aiming clicks on drain must parse WxH without String.prototype.split().
  const origSplit = String.prototype.split
  let splitCalls = 0
  String.prototype.split = function splitWrapper(this: string, ...args: Parameters<string["split"]>): string[] {
    splitCalls += 1
    return origSplit.apply(this, args)
  } as typeof String.prototype.split

  try {
    outbox.push({ kind: "click", x: 1260, y: 63 }, "1280x87")
    outbox.push({ kind: "text", text: "ok" })
    const drained = outbox.drain("1142x87")
    assert.deepEqual(drained, [
      { kind: "click", x: 1122, y: 63 },
      { kind: "text", text: "ok" },
    ])
    assert.equal(splitCalls, 0, "re-aiming clicks must parse WxH without String.prototype.split()")
  } finally {
    String.prototype.split = origSplit
  }
})
