import assert from "node:assert/strict"
import test from "node:test"

import { LocalIpcError } from "./local-ipc-error.js"
import { KernelPendingRequestRegistry } from "./websocket-pending-requests.js"

test("KernelPendingRequestRegistry resolves taken requests and keeps the response decryptor", async () => {
  const registry = new KernelPendingRequestRegistry(1_000)
  const request = registry.register<string>("request-1", "control")
  const decryptResponse = () => "decoded"

  request.setRelayDecryptResponse(decryptResponse)
  const pending = registry.take("request-1")
  assert.equal(pending?.relayDecryptResponse, decryptResponse)
  pending?.resolve("ok")

  assert.equal(await request.promise, "ok")
  assert.equal(registry.take("request-1"), null)
})

test("KernelPendingRequestRegistry rejects requests by lane", async () => {
  const registry = new KernelPendingRequestRegistry(1_000)
  const control = registry.register<string>("control-request", "control")
  const event = registry.register<string>("event-request", "event")

  registry.rejectMatching("closed", "event")
  await assert.rejects(event.promise, /closed/)

  const pendingControl = registry.take("control-request")
  pendingControl?.resolve("still-open")
  assert.equal(await control.promise, "still-open")
})

test("KernelPendingRequestRegistry rejects write failures once", async () => {
  const registry = new KernelPendingRequestRegistry(1_000)
  const request = registry.register<string>("request-1", "control")
  const error = new LocalIpcError("write kernel request", "write failed", "write_failed", true)

  request.reject(error)
  request.reject(error)

  await assert.rejects(request.promise, /write failed/)
})

test("KernelPendingRequestRegistry supports a bounded attempt timeout", async () => {
  const registry = new KernelPendingRequestRegistry(10_000)
  const startedAt = Date.now()
  const request = registry.register<string>("request-stalled", "control", 25)

  await assert.rejects(request.promise, (error: unknown) => {
    assert.ok(error instanceof LocalIpcError)
    assert.equal(error.code, "request_timeout")
    assert.equal(error.retryable, true)
    return true
  })
  assert.ok(Date.now() - startedAt < 1_000)
})

test("KernelPendingRequestRegistry leaves authorization waits untimed but rejects on disconnect", async () => {
  const registry = new KernelPendingRequestRegistry(1)
  const request = registry.register<string>("authorization", "control", 0)
  registry.noteTransportProgress("control")
  await new Promise(resolve => setTimeout(resolve, 25))
  const pending = registry.take("authorization")
  assert.equal(pending?.timeout, null)
  pending?.resolve("approved")
  assert.equal(await request.promise, "approved")

  const disconnected = registry.register<string>("authorization-2", "control", 0)
  registry.rejectMatching("closed", "control")
  await assert.rejects(disconnected.promise, /closed/)
})

test("transport progress extends a stall interval within the absolute deadline", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000 })
  const registry = new KernelPendingRequestRegistry(30)
  const request = registry.register<string>("progressing", "control", 30, 90)
  for (let elapsed = 0; elapsed < 60; elapsed += 20) {
    t.mock.timers.tick(20)
    registry.noteTransportProgress("control")
  }
  registry.take("progressing")?.resolve("complete")
  assert.equal(await request.promise, "complete")
})

test("repeated progress cannot extend the absolute response deadline", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000 })
  const registry = new KernelPendingRequestRegistry(30)
  const request = registry.register<string>("bounded", "control", 30, 90)
  const rejected = assert.rejects(request.promise, /timed out/)
  for (let elapsed = 0; elapsed < 80; elapsed += 20) {
    t.mock.timers.tick(20)
    registry.noteTransportProgress("control")
  }
  t.mock.timers.tick(10)
  await rejected
  assert.equal(registry.take("bounded"), null)
})

test("progress does not refresh another lane or a stalled response", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000 })
  const registry = new KernelPendingRequestRegistry(30)
  const event = registry.register<string>("event-stalled", "event", 30, 90)
  const control = registry.register<string>("control-progress", "control", 30, 90)
  const eventRejected = assert.rejects(event.promise, /timed out/)
  const controlRejected = assert.rejects(control.promise, /timed out/)
  t.mock.timers.tick(20)
  registry.noteTransportProgress("control")
  t.mock.timers.tick(10)
  await eventRejected
  t.mock.timers.tick(20)
  await controlRejected
})

test("KernelPendingRequestRegistry guards duplicate IDs, stale handles, invalid timeouts, and >32-bit delays", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000 })
  const registry = new KernelPendingRequestRegistry(1_000)

  assert.throws(() => registry.register("", "control"), /non-empty/)
  assert.throws(() => registry.register("bad-neg", "control", -1), /timeoutMs/)
  assert.throws(() => registry.register("bad-nan", "control", Number.NaN), /timeoutMs/)
  assert.throws(() => registry.register("bad-max", "control", 10, Number.NaN), /maximumWaitMs/)

  const first = registry.register<string>("dup-id", "control", 1_000)
  assert.throws(() => registry.register("dup-id", "control", 1_000), /duplicate/)
  registry.take("dup-id")?.resolve("first")
  assert.equal(await first.promise, "first")

  const second = registry.register<string>("dup-id", "control", 1_000)
  first.setRelayDecryptResponse(() => "stale")
  first.reject(new LocalIpcError("stale", "stale", "write_failed", true))
  const secondPending = registry.take("dup-id")
  assert.equal(secondPending?.relayDecryptResponse, null)
  secondPending?.resolve("second")
  assert.equal(await second.promise, "second")

  const longDelay = 2_147_483_647 + 5_000
  const longRequest = registry.register<string>("long-wait", "control", longDelay)
  const longRejected = assert.rejects(longRequest.promise, /timed out/)
  t.mock.timers.tick(10_000)
  assert.equal(registry.hasPending("control"), true)
  t.mock.timers.tick(longDelay - 10_000)
  await longRejected
})
