// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelLocalRetry } from "./browser-kernel-local-retry.js"

test("late local proof waits for accepted relay commands to settle", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  let pending = 1
  let attempts = 0
  const retry = new BrowserKernelLocalRetry({
    available: () => true,
    cooldownMs: () => 0,
    pendingControlRequestCount: () => pending,
    retry: async () => { attempts++ },
  })
  retry.schedule(false, true)
  context.mock.timers.tick(100)
  assert.equal(attempts, 0)
  pending = 0
  context.mock.timers.tick(30_100)
  assert.equal(attempts, 1)
  retry.close()
})

test("restart retry does not wait for replayable requests to time out", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  let attempts = 0
  const deps = {
    available: () => true,
    cooldownMs: () => 30_000,
    pendingControlRequestCount: () => 3,
    canReplayPendingControlRequests: () => true,
    retry: async () => { attempts++ },
  }
  const retry = new BrowserKernelLocalRetry(deps)
  retry.schedule()
  context.mock.timers.tick(30_100)
  assert.equal(attempts, 1, "pending replayable requests must not strand the client on Relay")
  retry.close()
})

test("a proven local kernel switches within a second of its accepted commands settling, not a cooldown later", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  let pending = 2
  let attempts = 0
  const retry = new BrowserKernelLocalRetry({
    available: () => true,
    cooldownMs: () => 0,
    pendingControlRequestCount: () => pending,
    canReplayPendingControlRequests: () => false,
    retry: async () => { attempts++ },
  })
  retry.schedule(false, true)
  context.mock.timers.tick(100)
  context.mock.timers.tick(1_000)
  assert.equal(attempts, 0, "still waiting while a command is in flight")
  pending = 0
  context.mock.timers.tick(1_000)
  assert.equal(attempts, 1)
  retry.close()
})

test("a client left on the relay follows another client of the tab back to direct without a cooldown", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  let attempts = 0
  const retry = new BrowserKernelLocalRetry({
    available: () => true,
    cooldownMs: () => 0,
    kernelDirect: () => true,
    retry: async () => { attempts++ },
  })
  retry.schedule()
  context.mock.timers.tick(100)
  assert.equal(attempts, 1, "the kernel is direct for the tab right now, so this client retries at once")
  retry.close()
})

test("retryNow replaces an armed long deadline and still waits for a command that cannot be replayed", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  let cooldown = 600_000
  let pending = 1
  let attempts = 0
  const retry = new BrowserKernelLocalRetry({
    available: () => true,
    cooldownMs: () => cooldown,
    pendingControlRequestCount: () => pending,
    canReplayPendingControlRequests: () => false,
    retry: async () => { attempts++ },
  })
  retry.schedule()
  cooldown = 0
  retry.retryNow()
  context.mock.timers.tick(100)
  assert.equal(attempts, 0, "an accepted command settles first")
  pending = 0
  context.mock.timers.tick(1_000)
  assert.equal(attempts, 1, "the old ten-minute deadline no longer applies")
  retry.close()
})

test("schedule and retryNow never overlap an in-flight retry and retryNow runs immediately once it settles", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  let attempts = 0, active = 0, maxActive = 0
  let releaseFirst!: () => void
  const retry = new BrowserKernelLocalRetry({
    available: () => true,
    cooldownMs: () => 0,
    retry: async () => {
      attempts += 1
      active += 1
      maxActive = Math.max(maxActive, active)
      if (attempts === 1) await new Promise<void>(resolve => { releaseFirst = resolve })
      active -= 1
    },
  })

  retry.schedule(false, true)
  context.mock.timers.tick(100)
  assert.equal(attempts, 1)

  // Both schedule() and retryNow() arrive while attempt 1 is still in flight.
  retry.schedule(false, true)
  retry.retryNow()
  context.mock.timers.tick(5_000)
  assert.equal(attempts, 1, "no overlapping retry starts while the first is still running")

  releaseFirst()
  await Promise.resolve()
  await Promise.resolve()
  await Promise.resolve()

  // Deferred retryNow() schedules immediately (100ms), not after the 30s afterAttempt cooldown.
  context.mock.timers.tick(100)
  assert.equal(attempts, 2, "deferred retryNow fires immediately once the in-flight attempt settles")
  assert.equal(maxActive, 1)
  retry.close()
})

test("a rejected retry does not leak an unhandled rejection and still reschedules recovery", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] })
  const unhandled: unknown[] = []
  const onUnhandled = (reason: unknown) => { unhandled.push(reason) }
  process.on("unhandledRejection", onUnhandled)
  context.after(() => process.off("unhandledRejection", onUnhandled))

  let attempts = 0
  const retry = new BrowserKernelLocalRetry({
    available: () => true,
    cooldownMs: () => 0,
    retry: async () => {
      attempts += 1
      if (attempts === 1) throw new Error("local_socket_refused")
    },
  })

  retry.schedule(false, true)
  context.mock.timers.tick(100)
  assert.equal(attempts, 1)
  await Promise.resolve()
  await Promise.resolve()
  await Promise.resolve()

  context.mock.timers.tick(30_100)
  assert.equal(attempts, 2, "recovery still schedules after a rejected retry")
  assert.equal(unhandled.length, 0, "rejected retry must not trigger unhandledRejection")
  retry.close()
})
