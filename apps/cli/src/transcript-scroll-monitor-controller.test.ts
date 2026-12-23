import assert from "node:assert/strict"
import test from "node:test"

import { createTranscriptScrollMonitorController } from "./transcript-scroll-monitor-controller.js"

test("transcript scroll monitor starts and stops one interval", () => {
  const harness = createHarness()

  harness.controller.start()
  harness.controller.start()
  harness.controller.stop()
  harness.controller.stop()

  assert.deepEqual(harness.calls(), ["interval:75", "clear:timer-1"])
})

test("transcript scroll monitor normalizes invalid intervalMs and ignores stale interval ticks after stop", () => {
  const calls: string[] = []
  const callbacks: Array<() => void> = []
  const controller = createTranscriptScrollMonitorController<string>({
    intervalMs: Number.NaN,
    scheduleInterval: (cb, ms) => {
      callbacks.push(cb)
      calls.push(`interval:${ms}`)
      return "t1"
    },
    clearInterval: (h) => { calls.push(`clear:${h}`) },
    monitorScroll: () => { calls.push("monitor") },
  })
  controller.start()
  controller.stop()
  callbacks[0]?.()
  assert.deepEqual(calls, ["interval:50", "clear:t1"])
})

function createHarness() {
  const calls: string[] = []
  const controller = createTranscriptScrollMonitorController<string>({
    intervalMs: 75,
    scheduleInterval: (_callback, intervalMs) => {
      calls.push(`interval:${intervalMs}`)
      return "timer-1"
    },
    clearInterval: (handle) => {
      calls.push(`clear:${handle}`)
    },
    monitorScroll: () => {
      calls.push("monitor")
    },
  })

  return {
    controller,
    calls: () => calls,
  }
}
