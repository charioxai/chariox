import assert from "node:assert/strict"
import test from "node:test"

import {
  createPromptDraftPersistController,
  type PromptDraftPersistRequest,
} from "./prompt-draft-persist-controller.js"

type FakeTimer = {
  callback: () => void
  delayMs: number
  cleared: boolean
}

function createHarness() {
  const timers: FakeTimer[] = []
  const persisted: PromptDraftPersistRequest[] = []
  const errors: Array<{ error: unknown; request: PromptDraftPersistRequest }> = []
  const controller = createPromptDraftPersistController<FakeTimer>({
    delayMs: 300,
    scheduleTimer(callback, delayMs) {
      const timer = { callback, delayMs, cleared: false }
      timers.push(timer)
      return timer
    },
    clearTimer(timer) {
      timer.cleared = true
    },
    async persistPromptDraft(request) {
      persisted.push(request)
    },
    onPersistError(error, request) {
      errors.push({ error, request })
    },
  })

  return { controller, errors, persisted, timers }
}

test("prompt draft persist controller coalesces scheduled drafts", async () => {
  const { controller, persisted, timers } = createHarness()

  controller.schedule("s1", "first")
  controller.schedule("s1", "second")

  assert.equal(timers[0]?.cleared, true)
  assert.equal(timers[1]?.delayMs, 300)
  timers[1]?.callback()
  await Promise.resolve()

  assert.deepEqual(persisted, [{ sessionId: "s1", promptDraft: "second" }])
})

test("prompt draft persist controller flushes the pending draft immediately", async () => {
  const { controller, persisted, timers } = createHarness()

  controller.schedule("s1", "draft")
  await controller.flush()

  assert.equal(timers[0]?.cleared, true)
  assert.deepEqual(persisted, [{ sessionId: "s1", promptDraft: "draft" }])
})

test("prompt draft persist controller can clear pending draft state", async () => {
  const { controller, persisted, timers } = createHarness()

  controller.schedule("s1", "draft")
  controller.clearPending()
  timers[0]?.callback()
  await Promise.resolve()

  assert.equal(timers[0]?.cleared, true)
  assert.deepEqual(persisted, [])
})

test("prompt draft persist controller ignores stale timers, normalizes NaN delay, and awaits in-flight persist on flush", async () => {
  const timers: FakeTimer[] = []
  let resolvePersist!: () => void
  let persistedCount = 0
  let flushResolved = false

  const controller = createPromptDraftPersistController<FakeTimer>({
    delayMs: Number.NaN,
    scheduleTimer(callback, delayMs) {
      const timer = { callback, delayMs, cleared: false }
      timers.push(timer)
      return timer
    },
    clearTimer(timer) { timer.cleared = true },
    persistPromptDraft: async () => {
      persistedCount += 1
      await new Promise<void>((resolve) => { resolvePersist = resolve })
    },
  })

  controller.schedule("s1", "first")
  assert.equal(timers[0]?.delayMs, 0)
  controller.schedule("s1", "second")
  // Firing stale first timer must not consume the second draft
  timers[0]?.callback()
  assert.equal(persistedCount, 0)

  timers[1]?.callback()
  assert.equal(persistedCount, 1)
  const flushing = controller.flush().then(() => { flushResolved = true })
  await Promise.resolve()
  assert.equal(flushResolved, false)
  resolvePersist()
  await flushing
  assert.equal(flushResolved, true)
})
