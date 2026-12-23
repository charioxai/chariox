// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelHeartbeatWatchdog } from "./browser-kernel-heartbeat-watchdog.js"

test("BrowserKernelHeartbeatWatchdog caches its default timer adapter and stops without Set allocations", () => {
  const prevWindow = (globalThis as Record<string, unknown>).window
  let nextId = 1
  const active = new Map<number, () => void>()
  ;(globalThis as Record<string, unknown>).window = {
    setTimeout(cb: () => void) {
      const id = nextId++
      active.set(id, cb)
      return id
    },
    clearTimeout(id: number) {
      active.delete(id)
    },
  }

  try {
    const watchdog = new BrowserKernelHeartbeatWatchdog({
      timeoutMs: 15_000,
      isActive: () => true,
      onTimeout: () => {},
    })
    const internals = watchdog as unknown as { timer: unknown }
    const firstTimer = internals.timer
    const secondTimer = internals.timer
    assert.strictEqual(firstTimer, secondTimer, "default timer adapter must be cached once, not reallocated per event")

    watchdog.noteActivity("event", "session:s1:a1")
    watchdog.noteActivity("event", "session:s2:a2")
    watchdog.noteActivity("inventory_event", "room_list")
    assert.equal(active.size, 3)

    const OriginalSet = globalThis.Set
    let setConstructions = 0
    class CountingSet<T> extends OriginalSet<T> {
      constructor(values?: readonly T[] | Iterable<T> | null) {
        super(values)
        setConstructions += 1
      }
    }
    globalThis.Set = CountingSet as unknown as typeof Set
    try {
      watchdog.stop()
      assert.equal(active.size, 0)
      assert.equal(setConstructions, 0, "stop() must clear watches directly without allocating a temporary Set")
    } finally {
      globalThis.Set = OriginalSet
    }
  } finally {
    if (prevWindow === undefined) delete (globalThis as Record<string, unknown>).window
    else (globalThis as Record<string, unknown>).window = prevWindow
  }
})
