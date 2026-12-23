// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import type { StoredRecord } from "../platform/resource-persistence.js"
import { mergeById } from "./merge.js"
import { defineWindowResource, noParams, type ResourceDecoder } from "./resource.js"
import { resources } from "./resources.js"
import { createDataStore, persistBatchMs } from "./store.js"
import { flushPromises, manualTime, memoryPersistence } from "./test-support.js"
import { decodeWindowResources, windowResources } from "./window-resources.js"

const k = (id: string) => id as KernelId
interface Row { readonly id: string; readonly name: string }

/** A window resource whose decoder arrives when the test says so (or fails to). */
function slowResource(name = "test.rows") {
  const imports: { resolve: (decoder: ResourceDecoder<readonly Row[]>) => void; reject: (error: Error) => void }[] = []
  const resource = defineWindowResource<readonly Row[], undefined>({
    name, scope: "kernel", params: noParams, cache: "persist", maxBytes: 64 * 1024, schema: 1, revision: "kernel-feed", feed: "rows", owners: ["contacts"],
    decoder: () => new Promise((resolve, reject) => { imports.push({ resolve, reject }) }),
  })
  const decoder: ResourceDecoder<readonly Row[]> = {
    sanitize: value => Array.isArray(value) ? value.flatMap(row => typeof row?.id === "string" && typeof row.name === "string" ? [{ id: row.id, name: row.name }] : []) : undefined,
    persistData: rows => rows.filter(row => row.name !== "draft"),
    merge: mergeById<Row>(row => row.id),
  }
  return {
    resource,
    imports,
    arrive: async () => { assert.ok(imports.length > 0, "the decoder was asked for"); imports.at(-1)!.resolve(decoder); await flushPromises() },
    fail: async () => { imports.at(-1)!.reject(new Error("chunk did not load")); await flushPromises() },
  }
}
const remembered = (principal: string, data: readonly Row[]): StoredRecord =>
  ({ principal, kernel: "k1", resource: "test.rows", params: "", data, revision: "r1", fetchedAt: 1, confirmedAt: 1, schema: 1 })

test("every window resource is registered centrally and its decoder loads only when asked", async () => {
  const names = new Set(resources.map(resource => resource.name))
  for (const resource of windowResources) {
    assert.ok(names.has(resource.name), `${resource.name} is in the registry`)
    assert.equal(resource.windowDecoder.loaded(), false, `${resource.name}: nothing loaded its decoder yet`)
    assert.throws(() => resource.sanitize([]), /has not loaded/, `${resource.name}: no read before the decoder`)
  }
  for (const resource of resources) if (!windowResources.includes(resource as never)) assert.equal(resource.windowDecoder, null, `${resource.name} decodes from the first paint`)
  await decodeWindowResources()
  for (const resource of windowResources) assert.equal(resource.windowDecoder.loaded(), true, `${resource.name}: loaded`)
})

test("a window resource's remembered record is read as soon as its decoder is in: the window's first read has it", async () => {
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: null, remembered: [remembered("p1", [{ id: "a", name: "Ana" }])], resources: [rows.resource] })
  const load = rows.resource.windowDecoder.load()
  await rows.arrive(); await load
  const view = store.view(rows.resource, k("k1"), undefined)
  assert.ok(view.state === "data" && view.data[0]!.name === "Ana" && !view.fresh, "the remembered rows, at the first read")
  assert.equal(store.revision(rows.resource, k("k1"), undefined), "r1", "the feed watch names the remembered revision")
})

test("a feed snapshot that arrives while the decoder loads is kept and merged over the remembered record once it is in", async () => {
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: null, remembered: [remembered("p1", [{ id: "b", name: "Ben" }, { id: "a", name: "Ana" }])], resources: [rows.resource] })
  let notified = 0
  store.subscribe(() => { notified++ })
  const opening = rows.resource.windowDecoder.load()
  store.put(rows.resource, k("k1"), undefined, [{ id: "a", name: "Ana" }, { id: "b", name: "Ben B." }, { id: "c", name: "Cy" }], { revision: "r2" })
  store.put(rows.resource, k("k1"), undefined, [{ id: "c", name: "Cyrus" }, { id: "a", name: "Ana" }, { id: "b", name: "Ben B." }], { revision: "r3" })
  assert.equal(rows.imports.length, 1, "one load for the window and the writes")
  await rows.arrive(); await opening
  const view = store.view(rows.resource, k("k1"), undefined)
  assert.ok(view.state === "data" && view.fresh)
  assert.deepEqual(view.data.map(row => row.name), ["Ben B.", "Ana", "Cyrus"], "remembered order kept, both snapshots applied in order")
  assert.equal(store.revision(rows.resource, k("k1"), undefined), "r3")
  assert.ok(notified > 0, "views redraw once the waiting writes are applied")
})

test("a write with nothing remembered waits for the decoder too, and is stored through it", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, resources: [rows.resource], ...time })
  store.put(rows.resource, k("k1"), undefined, [{ id: "a", name: "Ana" }, { id: "d", name: "draft" }])
  assert.equal(store.view(rows.resource, k("k1"), undefined).state, "never-loaded", "nothing readable before the decoder")
  await rows.arrive()
  time.advance(persistBatchMs); await flushPromises()
  const view = store.view(rows.resource, k("k1"), undefined)
  assert.ok(view.state === "data" && view.data.length === 2)
  assert.deepEqual([...disk.shared.values()].map(record => record.data), [[{ id: "a", name: "Ana" }]], "the decoder's persistData chose what is stored")
})

test("a read before the decoder loaded is reported once, starts the load, and the data shows when it is in", async () => {
  const reports: string[] = []
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: null, remembered: [remembered("p1", [{ id: "a", name: "Ana" }])], resources: [rows.resource], report: message => { reports.push(message) } })
  let notified = 0
  store.subscribe(() => { notified++ })
  assert.equal(store.view(rows.resource, k("k1"), undefined).state, "never-loaded")
  assert.deepEqual(store.holders(rows.resource), [])
  assert.deepEqual(reports, ["test.rows was read before its decoder loaded"])
  await rows.arrive()
  assert.equal(notified, 1)
  assert.equal(store.view(rows.resource, k("k1"), undefined).state, "data")
})

test("a decoder that failed to load keeps the waiting writes; the next use loads it again and applies them", async () => {
  const reports: string[] = []
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: null, resources: [rows.resource], report: message => { reports.push(message) } })
  store.put(rows.resource, k("k1"), undefined, [{ id: "a", name: "Ana" }])
  await rows.fail()
  assert.deepEqual(reports, ["the decoder of test.rows did not load"])
  store.put(rows.resource, k("k2"), undefined, [{ id: "b", name: "Ben" }])
  assert.equal(rows.imports.length, 2, "the next use asks for the decoder again")
  await rows.arrive()
  assert.deepEqual(store.holders(rows.resource).map(holder => [holder.kernel, holder.data.map(row => row.name)]), [["k1", ["Ana"]], ["k2", ["Ben"]]], "no write was dropped")
})

test("a decoder that failed to load and is then loaded by a window's Retry applies the writes that waited, with no store call in between", async () => {
  const reports: string[] = []
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: null, resources: [rows.resource], report: message => { reports.push(message) } })
  let notified = 0
  store.subscribe(() => { notified++ })
  store.put(rows.resource, k("k1"), undefined, [{ id: "a", name: "Ana" }])
  await rows.fail()
  assert.deepEqual(reports, ["the decoder of test.rows did not load"])
  const retry = rows.resource.windowDecoder.load()
  assert.equal(rows.imports.length, 2, "the window's Retry asks for the decoder again")
  await rows.arrive()
  await retry
  assert.ok(notified > 0, "the store tells its readers once the waiting writes are in")
  assert.deepEqual(store.holders(rows.resource).map(holder => [holder.kernel, holder.data.map(row => row.name)]), [["k1", ["Ana"]]], "the write that waited is applied")
  assert.equal(store.view(rows.resource, k("k1"), undefined).state, "data")
})

test("writes waiting for a decoder belong to the person who was signed in: another person's page never applies them", async () => {
  const rows = slowResource()
  const store = createDataStore({ principal: "p1", persistence: null, resources: [rows.resource] })
  store.put(rows.resource, k("k1"), undefined, [{ id: "a", name: "Ana" }])
  await store.settlePrincipal("p2")
  await rows.arrive()
  assert.equal(store.view(rows.resource, k("k1"), undefined).state, "never-loaded")
})
