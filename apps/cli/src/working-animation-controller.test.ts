import assert from "node:assert/strict"
import test from "node:test"

import { createWorkingAnimationController } from "./working-animation-controller.js"

test("working animation repaints session chrome while working", () => {
  const harness = createHarness({ sessionStatusMode: "working" })

  harness.controller.tick()

  assert.deepEqual(harness.calls(), ["frame", "chrome"])
})

test("working animation repaints split pane footers when split mode is enabled", () => {
  const harness = createHarness({ splitAgentResponseMode: true })

  harness.controller.tick()

  assert.deepEqual(harness.calls(), ["frame", "footers"])
})

test("working animation starts and stops one interval", () => {
  const harness = createHarness()

  harness.controller.start()
  harness.controller.start()
  harness.controller.stop()
  harness.controller.stop()

  assert.deepEqual(harness.calls(), ["interval:120", "clear:timer-1"])
})

// MP-08 / MP-09 / MP-10 / MP-11 A12-S02: idle native clients keep goal clocks live.
test("working animation repaints an idle goal clock without split panes", () => {
  const harness=createHarness({hasGoalClock:true})
  harness.controller.tick()
  assert.deepEqual(harness.calls(),["frame","chrome"])
})

function createHarness(options: {
  hasWaitingDeadline?: boolean
  sessionStatusMode?: string
  splitAgentResponseMode?: boolean
  hasGoalClock?: boolean
} = {}) {
  const calls: string[] = []
  const controller = createWorkingAnimationController<string>({
    intervalMs: 120,
    scheduleInterval: (_callback, intervalMs) => {
      calls.push(`interval:${intervalMs}`)
      return "timer-1"
    },
    clearInterval: (handle) => {
      calls.push(`clear:${handle}`)
    },
    incrementFrame: () => {
      calls.push("frame")
    },
    sessionStatusMode: () => options.sessionStatusMode ?? "idle",
    hasWaitingDeadline: () => options.hasWaitingDeadline ?? false,
    hasGoalClock: () => options.hasGoalClock ?? false,
    splitAgentResponseMode: () => options.splitAgentResponseMode ?? false,
    updateSessionChrome: () => {
      calls.push("chrome")
    },
    renderSplitPaneFooters: () => {
      calls.push("footers")
    },
  })

  return {
    controller,
    calls: () => calls,
  }
}

test("MP-08/MP-09/MP-10/MP-11 waiting deadlines repaint once per second while native provider is idle", () => {
  const harness = createHarness({ hasWaitingDeadline: true })
  for (let i = 0; i < 9; i++) harness.controller.tick()
  assert.equal(harness.calls().filter((call) => call === "chrome").length, 1)
})

test("working animation normalizes invalid intervalMs and ignores stale scheduled callbacks after stop", () => {
  const calls: string[] = []
  const callbacks: Array<() => void> = []
  const controller = createWorkingAnimationController<string>({
    intervalMs: Number.NaN,
    scheduleInterval: (cb, ms) => {
      callbacks.push(cb)
      calls.push(`interval:${ms}`)
      return "timer-1"
    },
    clearInterval: (handle) => { calls.push(`clear:${handle}`) },
    incrementFrame: () => { calls.push("frame") },
    sessionStatusMode: () => "working",
    splitAgentResponseMode: () => false,
    updateSessionChrome: () => { calls.push("chrome") },
    renderSplitPaneFooters: () => { calls.push("footers") },
  })
  controller.start()
  controller.stop()
  callbacks[0]?.()
  assert.deepEqual(calls, ["interval:120", "clear:timer-1"])
})
