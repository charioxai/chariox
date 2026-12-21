// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import {
  BrowserKernelRequestCorrelation,
  requestKind,
  safeRequestSummary,
} from "./browser-kernel-request-correlation.js"

test("BrowserKernelRequestCorrelation.count, requestKind, and safeRequestSummary avoid per-call array and Set allocations", () => {
  const correlation = new BrowserKernelRequestCorrelation()
  for (let i = 0; i < 6; i += 1) {
    correlation.register({
      lane: i % 2 === 0 ? "control" : "event",
      requestId: `req-${i}`,
      requestKind: "Ping",
      timeoutMs: 0,
      timeoutMessage: "timeout",
      resolve: () => {},
      reject: () => {},
      relayPrivateKey: null,
    })
  }

  const originalArrayFrom = Array.from
  const originalObjectKeys = Object.keys
  const OriginalSet = globalThis.Set
  let arrayFromCalls = 0
  let objectKeysCalls = 0
  let setConstructed = 0

  Array.from = ((...args: Parameters<typeof Array.from>) => {
    arrayFromCalls += 1
    return (originalArrayFrom as (...a: unknown[]) => unknown[])(...args)
  }) as typeof Array.from
  Object.keys = ((obj: object) => {
    objectKeysCalls += 1
    return originalObjectKeys(obj)
  }) as typeof Object.keys
  globalThis.Set = new Proxy(OriginalSet, {
    construct(target, args, newTarget) {
      setConstructed += 1
      return Reflect.construct(target, args, newTarget)
    },
  })

  try {
    assert.equal(correlation.count(), 6)
    assert.equal(correlation.count("control"), 3)
    assert.equal(correlation.count("event"), 3)
    assert.equal(arrayFromCalls, 0)

    assert.equal(requestKind({ ListSessions: null }), "ListSessions")
    assert.equal(requestKind({}), "unknown")
    assert.equal(objectKeysCalls, 0)

    const summary = safeRequestSummary({
      KernelBrowser: { command: { op: "mirror_next", after_sequence: 7, wait_ms: 500 } },
    })
    assert.deepEqual(summary, { op: "mirror_next", after_sequence: 7, wait_ms: 500 })
    assert.equal(setConstructed, 0)
  } finally {
    Array.from = originalArrayFrom
    Object.keys = originalObjectKeys
    globalThis.Set = OriginalSet
    correlation.rejectAll("cleanup")
  }
})
