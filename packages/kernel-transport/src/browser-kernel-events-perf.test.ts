// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelEventDispatcher } from "./browser-kernel-events.js"

test("BrowserKernelEventDispatcher.emit avoids JSON.stringify and per-event Map/Set allocations on normal delivery", () => {
  const dispatcher = new BrowserKernelEventDispatcher()
  const owner = {}
  dispatcher.registerOwner(owner)

  let delivered = 0
  dispatcher.add(() => {
    delivered += 1
  })

  const originalStringify = JSON.stringify
  const OriginalMap = globalThis.Map
  const OriginalSet = globalThis.Set
  let stringifyCalls = 0
  let mapConstructed = 0
  let setConstructed = 0

  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return originalStringify(...args)
  }) as typeof JSON.stringify
  globalThis.Map = new Proxy(OriginalMap, {
    construct(target, args, newTarget) {
      mapConstructed += 1
      return Reflect.construct(target, args, newTarget)
    },
  })
  globalThis.Set = new Proxy(OriginalSet, {
    construct(target, args, newTarget) {
      setConstructed += 1
      return Reflect.construct(target, args, newTarget)
    },
  })

  try {
    for (let eventId = 1; eventId <= 20; eventId += 1) {
      dispatcher.emit(
        { event: "heartbeat", session_id: "s-1" },
        { scope: "session", sessionId: "s-1", attachmentId: "a-1", eventId },
        owner,
      )
    }
    assert.equal(delivered, 20)
    assert.equal(stringifyCalls, 0)
    assert.equal(mapConstructed, 0)
    assert.equal(setConstructed, 0)
  } finally {
    JSON.stringify = originalStringify
    globalThis.Map = OriginalMap
    globalThis.Set = OriginalSet
    dispatcher.unregisterOwner(owner)
  }
})
