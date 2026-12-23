// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { createOptimisticResourceController } from "./optimistic-action.js"
import { mergeValue } from "./merge.js"
import { defineResource, noParams } from "./resource.js"
import { createDataStore } from "./store.js"
import { flushPromises, manualTime, memoryPersistence } from "./test-support.js"

const setting = defineResource<string, undefined>({
  name: "test.setting",
  scope: "kernel",
  params: noParams,
  cache: "memory",
  maxBytes: 256,
  limit: 10,
  schema: 1,
  revision: "kernel-poll",
  feed: null,
  owners: ["settings"],
  sanitize: value => typeof value === "string" ? value : undefined,
  merge: mergeValue,
})

const kernel = "k1" as KernelId

test("Row 670 optimistic resource action applies synchronously, advances revision, and confirms on reply", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(setting, kernel, undefined, "ask")
  const controller = createOptimisticResourceController()
  let resolveSend!: (value: string) => void
  const read = controller.fence()
  const pending = controller.run({
    store,
    resource: setting,
    kernel,
    params: undefined,
    predict: (_prev: string | undefined, next: string) => next,
    send: (_next: string) => new Promise<string>(resolve => { resolveSend = resolve }),
  }, "automatic")

  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "automatic", fresh: true }, "predicted value is visible immediately before the kernel answers")
  assert.equal(read(), false, "a poll that started before the write cannot overwrite the prediction")

  resolveSend("automatic")
  assert.equal(await pending, "automatic")
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "automatic", fresh: true })
  store.close()
})

test("Row 670 optimistic resource action rolls back to the previous value when the kernel refuses", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(setting, kernel, undefined, "ask")
  const controller = createOptimisticResourceController()
  let rejectSend!: (error: Error) => void
  const pending = controller.run({
    store,
    resource: setting,
    kernel,
    params: undefined,
    predict: (_prev: string | undefined, next: string) => next,
    send: (_next: string) => new Promise<string>((_resolve, reject) => { rejectSend = reject }),
  }, "automatic")

  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "automatic", fresh: true })
  rejectSend(new Error("refused by kernel"))
  await assert.rejects(pending, /refused by kernel/)
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "ask", fresh: true }, "refusal rolls back to the pre-action value")
  store.close()
})

test("Row 670 an older slow action cannot overwrite or roll back a newer optimistic action", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(setting, kernel, undefined, "off")
  const controller = createOptimisticResourceController()
  let rejectFirst!: (error: Error) => void
  let resolveSecond!: (value: string) => void

  const first = controller.run({
    store,
    resource: setting,
    kernel,
    params: undefined,
    predict: (_prev: string | undefined, next: string) => next,
    send: (_next: string) => new Promise<string>((_resolve, reject) => { rejectFirst = reject }),
  }, "when_busy")

  const second = controller.run({
    store,
    resource: setting,
    kernel,
    params: undefined,
    predict: (_prev: string | undefined, next: string) => next,
    send: (_next: string) => new Promise<string>(resolve => { resolveSecond = resolve }),
  }, "always_heavy")

  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "always_heavy", fresh: true })
  rejectFirst(new Error("first timed out"))
  await assert.rejects(first, /first timed out/)
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "always_heavy", fresh: true }, "stale refusal does not clobber newer optimistic choice")

  resolveSecond("always_heavy")
  await second
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "always_heavy", fresh: true })
  store.close()
})

const persisted = defineResource<string, undefined>({ ...setting, name: "test.persisted", cache: "persist" })
const deferred = <T,>() => { let resolve!: (value: T) => void, reject!: (error: Error) => void; const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej }); return { promise, resolve, reject } }
const write = <T,>(store: ReturnType<typeof createDataStore>, controller: ReturnType<typeof createOptimisticResourceController>, resource: typeof setting, value: string, answer: Promise<T>) =>
  controller.run({ store, resource, kernel, params: undefined, predict: (_previous: string | undefined, next: string) => next, send: (_next: string) => answer as unknown as Promise<string> }, value)

test("Row 670 two refused writes roll back to the last value the kernel confirmed, not to a refused prediction", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(setting, kernel, undefined, "off")
  const controller = createOptimisticResourceController()
  const first = deferred<string>(), second = deferred<string>()
  const one = write(store, controller, setting, "when_busy", first.promise)
  const two = write(store, controller, setting, "always_heavy", second.promise)
  first.reject(new Error("refused")); second.reject(new Error("refused"))
  await assert.rejects(one); await assert.rejects(two)
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "off", fresh: true })
  store.close()
})

test("Row 670 a refused first write leaves a record the kernel never confirmed unloaded", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  const controller = createOptimisticResourceController()
  const answer = deferred<string>()
  const pending = write(store, controller, setting, "automatic", answer.promise)
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "automatic", fresh: false }, "the person's choice shows at once")
  answer.reject(new Error("refused"))
  await assert.rejects(pending)
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "never-loaded" })
  store.close()
})

test("Row 670 a prediction is drawn over the record but never stored, confirmed or shared with other tabs", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const store = createDataStore({ principal: "p", persistence: disk.persistence, now: time.now, schedule: time.schedule, resources: [persisted] })
  store.put(persisted, kernel, undefined, "ask")
  time.advance(1_000); await flushPromises(); await store.flush()
  const before = JSON.stringify([...disk.shared.values()])
  const confirmedAt = store.confirmedAt(persisted, kernel, undefined)
  const controller = createOptimisticResourceController()
  const answer = deferred<string>()
  const pending = write(store, controller, persisted, "automatic", answer.promise)
  assert.equal((store.view(persisted, kernel, undefined) as { data?: string }).data, "automatic")
  time.advance(1_000); await flushPromises(); await store.flush()
  assert.equal(JSON.stringify([...disk.shared.values()]), before, "nothing of the prediction reaches the disk")
  assert.equal(store.confirmedAt(persisted, kernel, undefined), confirmedAt, "the prediction is not a confirmation")
  answer.resolve("automatic")
  await pending
  time.advance(1_000); await flushPromises(); await store.flush()
  assert.match(JSON.stringify([...disk.shared.values()]), /"data":"automatic"/, "the kernel's answer is stored")
  store.close()
})

test("Row 670 a background read that started while a write waited for the kernel, or before a write, does not commit", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  const controller = createOptimisticResourceController()
  const quiet = controller.fence()
  assert.equal(quiet(), true, "with no write, a read commits")
  const answer = deferred<string>()
  const pending = write(store, controller, setting, "automatic", answer.promise)
  assert.equal(quiet(), false, "a write started after the read began")
  const during = controller.fence()
  answer.resolve("automatic")
  await pending
  assert.equal(during(), false, "the read began while the write waited: what it read may be older than the write")
  assert.equal(controller.fence()(), true)
  store.close()
})

test("Row 670 a feed-confirmed optimistic action keeps its prediction until the feed snapshot advances revision, and rolls back on failure", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(setting, kernel, undefined, "before", { revision: "rev-1" })
  const controller = createOptimisticResourceController()
  const ack = deferred<void>()
  const pending = controller.run({
    store,
    resource: setting,
    kernel,
    params: undefined,
    predict: () => "after",
    send: () => ack.promise,
  })
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "after", fresh: true }, "predicted immediately")
  ack.resolve(undefined)
  await pending
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "after", fresh: true }, "prediction stays until feed arrives, no flicker back")
  store.put(setting, kernel, undefined, "from-feed", { revision: "rev-2" })
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "from-feed", fresh: true }, "feed snapshot supersedes prediction")

  const refused = deferred<void>()
  const failing = controller.run({
    store,
    resource: setting,
    kernel,
    params: undefined,
    predict: () => "bad",
    send: () => refused.promise,
  })
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "bad", fresh: true })
  refused.reject(new Error("refused"))
  await assert.rejects(failing, /refused/)
  assert.deepEqual(store.view(setting, kernel, undefined), { state: "data", data: "from-feed", fresh: true }, "refusal rolls back to authoritative value")
  store.close()
})

const cardsResource = defineResource<readonly string[], undefined>({
  name: "test.cards",
  scope: "kernel",
  params: noParams,
  cache: "memory",
  maxBytes: 1024,
  limit: 10,
  schema: 1,
  revision: "kernel-poll",
  feed: null,
  owners: ["inbox"],
  sanitize: value => Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : undefined,
  merge: mergeValue,
})

test("Row 1546 a record read before the change does not end the prediction, before or after the answer; one that carries it or a second does", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(setting, kernel, undefined, "ask", { revision: "r1" })
  const controller = createOptimisticResourceController()
  const shown = () => { const view = store.view(setting, kernel, undefined); return view.state === "data" ? view.data : undefined }
  const run = (value: string) => {
    let answer!: () => void
    const done = controller.run({
      store, resource: setting, kernel, params: undefined,
      predict: (_previous: string | undefined, next: string) => next,
      send: () => new Promise<void>(resolve => { answer = resolve }),
      reflected: (confirmed: string | undefined, next: string) => confirmed === next,
    }, value)
    return async () => { answer(); await done }
  }
  const first = run("automatic")
  store.put(setting, kernel, undefined, "ask, with other words", { revision: "r2" })
  await first()
  assert.equal(shown(), "automatic", "arrived before the answer")
  store.put(setting, kernel, undefined, "ask, with more words", { revision: "r2b" })
  assert.equal(shown(), "automatic", "arrived after the answer, still read before the change")
  store.put(setting, kernel, undefined, "automatic", { revision: "r2c" })
  store.put(setting, kernel, undefined, "changed elsewhere", { revision: "r2d" })
  assert.equal(shown(), "changed elsewhere", "the change had arrived")

  const refused = run("always")
  await refused()
  store.put(setting, kernel, undefined, "refused after all", { revision: "r3" })
  assert.equal(shown(), "always")
  t.mock.timers.tick(1000)
  assert.equal(shown(), "refused after all", "the machine's word counts in the end")

  const quiet = run("later")
  await quiet()
  t.mock.timers.tick(1000)
  assert.equal(shown(), "later", "no record, nothing to go back to")
  store.put(setting, kernel, undefined, "refused late", { revision: "r3b" })
  assert.equal(shown(), "refused late")

  const second = run("never")
  store.put(setting, kernel, undefined, "never", { revision: "r4" })
  await second()
  store.put(setting, kernel, undefined, "ask", { revision: "r5" })
  assert.equal(shown(), "ask", "an arrived change ended the prediction with the answer")
  store.close()
})

test("Row 670 independent rows on the same machine keep pending predictions when another row fails or settles first", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(cardsResource, kernel, undefined, ["card-a", "card-b", "card-c"])
  const controller = createOptimisticResourceController()

  const dismissA = deferred<readonly string[]>()
  const dismissB = deferred<readonly string[]>()
  const runA = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "card-a",
    predict: prev => prev?.filter(id => id !== "card-a"),
    send: () => dismissA.promise,
  })
  const runB = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "card-b",
    predict: prev => prev?.filter(id => id !== "card-b"),
    send: () => dismissB.promise,
  })
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["card-c"], fresh: true }, "both cards disappear immediately")

  // Card B fails first while card A is still waiting: B returns, A stays dismissed.
  dismissB.reject(new Error("card-b refused"))
  await assert.rejects(runB, /card-b refused/)
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["card-b", "card-c"], fresh: true }, "B rolled back while A's pending dismissal stayed intact")

  // Dismiss card C while A is still waiting; C confirms first with a snapshot predating A.
  const dismissC = deferred<readonly string[]>()
  const runC = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "card-c",
    predict: prev => prev?.filter(id => id !== "card-c"),
    send: () => dismissC.promise,
  })
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["card-b"], fresh: true })

  dismissC.resolve(["card-a", "card-b"])
  await runC
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["card-b"], fresh: true }, "C's reply predating A keeps A's pending dismissal applied over C's confirmed list")

  // Now A confirms: final authoritative list keeps both A and C dismissed.
  dismissA.resolve(["card-b"])
  await runA
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["card-b"], fresh: true })
  store.close()
})

test("Row 670 delayed older whole-list reply never overwrites a newer confirmed row change", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(cardsResource, kernel, undefined, ["sub-a:ok", "sub-b:ok"])
  const controller = createOptimisticResourceController()

  const pauseA = deferred<readonly string[]>()
  const pauseB = deferred<readonly string[]>()
  const runA = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "sub-a:pause",
    predict: prev => prev?.map(row => row === "sub-a:ok" ? "sub-a:paused" : row),
    send: () => pauseA.promise,
  })
  const runB = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "sub-b:pause",
    predict: prev => prev?.map(row => row === "sub-b:ok" ? "sub-b:paused" : row),
    send: () => pauseB.promise,
  })
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["sub-a:paused", "sub-b:paused"], fresh: true })

  // B's reply arrives first (both paused), then A's delayed older snapshot arrives (only A paused).
  pauseB.resolve(["sub-a:paused", "sub-b:paused"])
  await runB
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["sub-a:paused", "sub-b:paused"], fresh: true })

  pauseA.resolve(["sub-a:paused", "sub-b:ok"])
  await runA
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["sub-a:paused", "sub-b:paused"], fresh: true }, "delayed older whole-list response must not unpause confirmed row B")
  assert.deepEqual(store.confirmed(cardsResource, kernel, undefined), ["sub-a:paused", "sub-b:paused"], "confirmed baseline keeps B paused")
  store.close()
})

test("Row 670 accepted same-item response stays as rollback baseline if a newer choice on that item is refused", async () => {
  const store = createDataStore({ principal: "p", persistence: null })
  store.put(cardsResource, kernel, undefined, ["sub-a:ok"])
  const controller = createOptimisticResourceController()

  const pauseA = deferred<readonly string[]>()
  const resumeA = deferred<readonly string[]>()
  const runPause = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "sub-a:pause",
    predict: prev => prev?.map(row => row.startsWith("sub-a:") ? "sub-a:paused" : row),
    send: () => pauseA.promise,
  })
  const runResume = controller.run({
    store,
    resource: cardsResource,
    kernel,
    params: undefined,
    itemKey: "sub-a:pause",
    predict: prev => prev?.map(row => row.startsWith("sub-a:") ? "sub-a:ok" : row),
    send: () => resumeA.promise,
  })
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["sub-a:ok"], fresh: true }, "newer Resume overlay stays shown while both are in flight")

  // Pause succeeds first: accepted paused state is stored as confirmed baseline beneath Resume's overlay.
  pauseA.resolve(["sub-a:paused"])
  await runPause
  assert.deepEqual(store.confirmed(cardsResource, kernel, undefined), ["sub-a:paused"], "accepted Pause saved as confirmed baseline")
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["sub-a:ok"], fresh: true }, "newer Resume overlay stays visible while Resume is waiting")

  // Resume is refused: rolls back to the accepted paused baseline, not the pre-Pause unpaused state.
  resumeA.reject(new Error("resume refused"))
  await assert.rejects(runResume, /resume refused/)
  assert.deepEqual(store.view(cardsResource, kernel, undefined), { state: "data", data: ["sub-a:paused"], fresh: true }, "refusal rolls back to the accepted paused state")
  store.close()
})
