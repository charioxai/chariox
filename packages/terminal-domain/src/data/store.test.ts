// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import type { ExternalChange, StoredRecord } from "../platform/resource-persistence.js"
import { personInboxResource } from "../notification-center/person-inbox.js"
import { mergeById } from "./merge.js"
import { defineResource, noParams } from "./resource.js"
import { kernelsResource, roomListResource, roomViewLimit, roomViewResource } from "./resources.js"
import { createDataStore, persistBatchMs } from "./store.js"
import { flushPromises, manualTime, memoryPersistence } from "./test-support.js"

const k = (id: string) => id as KernelId
const kernelRecord = (principal: string, entries: readonly object[], extra: Partial<StoredRecord> = {}): StoredRecord =>
  ({ principal, kernel: null, resource: "kernels", params: "", data: entries, revision: null, fetchedAt: 1, confirmedAt: 1, schema: 1, ...extra })
const entry = (id: string, name: string, extra: object = {}) => ({ kernelId: id, displayName: name, issuer: "cloud", machineName: null, machineId: null, ...extra })

test("dp-S2 records of the last principal are in the store before anything renders, and are not fresh", () => {
  const { persistence } = memoryPersistence()
  const store = createDataStore({ principal: "p1", persistence, remembered: [kernelRecord("p1", [entry("a", "Studio")]), kernelRecord("p2", [entry("z", "Other person")])] })
  const view = store.view(kernelsResource, null, undefined)
  assert.equal(view.state, "data", "the first read already has the remembered kernels")
  assert.ok(view.state === "data" && view.data[0]?.displayName === "Studio" && view.fresh === false)
  assert.equal(store.holders(kernelsResource).length, 1, "a record of another principal is never loaded")
})

test("dp-S2 a resource nobody remembered is never-loaded, and a record of another shape or version reads as absent", () => {
  const { persistence } = memoryPersistence()
  const store = createDataStore({ principal: "p1", persistence, remembered: [kernelRecord("p1", [entry("a", "Studio")], { schema: 99 }), kernelRecord("p1", "not a list" as never, { resource: "kernels", params: "x" })] })
  assert.equal(store.view(kernelsResource, null, undefined).state, "never-loaded")
  assert.equal(store.view(roomListResource, k("a"), undefined).state, "never-loaded")
})

test("dp-S2 a Cloud-scoped record (no kernel) survives a write and a reload", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const first = createDataStore({ principal: "p1", persistence: disk.persistence, ...time })
  first.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  time.advance(persistBatchMs); await flushPromises()
  const stored = [...disk.shared.values()]
  assert.equal(stored.length, 1)
  assert.equal(stored[0]!.kernel, null)
  const second = createDataStore({ principal: "p1", persistence: disk.persistence, remembered: await disk.persistence.readAll("p1") })
  const view = second.view(kernelsResource, null, undefined)
  assert.ok(view.state === "data" && view.data.length === 1 && view.data[0]!.kernelId === "a")
})

test("dp-S2 new data merges in place: same identities, same order, changed fields updated, new items appended", () => {
  const store = createDataStore({ principal: "p1", persistence: null })
  store.put(kernelsResource, null, undefined, [entry("b", "Beta"), entry("a", "Alpha")] as never)
  const first = store.view(kernelsResource, null, undefined)
  assert.ok(first.state === "data")
  const [beta, alpha] = first.data
  store.put(kernelsResource, null, undefined, [entry("a", "Alpha"), entry("c", "Gamma"), entry("b", "Beta renamed")] as never)
  const second = store.view(kernelsResource, null, undefined)
  assert.ok(second.state === "data")
  assert.deepEqual(second.data.map(item => item.kernelId), ["b", "a", "c"], "order of what was shown is kept, the new item is last")
  assert.ok(second.data[1] === alpha, "an unchanged item is the same object")
  assert.ok(second.data[0] !== beta && second.data[0]!.displayName === "Beta renamed", "a changed item is replaced")
  store.put(kernelsResource, null, undefined, [entry("a", "Alpha"), entry("c", "Gamma"), entry("b", "Beta renamed")] as never)
  assert.ok(store.view(kernelsResource, null, undefined) === second, "the same answer again redraws nothing")
  store.put(kernelsResource, null, undefined, [entry("c", "Gamma")] as never)
  const third = store.view(kernelsResource, null, undefined)
  assert.ok(third.state === "data" && third.data.length === 1, "an item the authority omitted is dropped")
})

test("dp-S2 mergeById keeps what the authority repeats and appends what is new", () => {
  const merge = mergeById((item: { id: string; n: number }) => item.id)
  const before = [{ id: "x", n: 1 }, { id: "y", n: 2 }]
  assert.ok(merge(before, [{ id: "x", n: 1 }, { id: "y", n: 2 }]) === before)
  const after = merge(before, [{ id: "z", n: 3 }, { id: "y", n: 2 }])
  assert.deepEqual(after.map(item => item.id), ["y", "z"])
  assert.ok(after[0] === before[1])
})

test("dp-S2 sign-out deletes every record, in memory and on disk, and another tab drops them too", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const tabs = new Set<(change: ExternalChange) => void>()
  const one = memoryPersistence(disk.shared, tabs), two = memoryPersistence(disk.shared, tabs)
  const here = createDataStore({ principal: "p1", persistence: one.persistence, ...time })
  const there = createDataStore({ principal: "p1", persistence: two.persistence, ...time })
  here.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  here.put(roomListResource, k("a"), undefined, { schema_version: 14, inventory_version: "i", structural_version: "s", activity_revision: "r", sessions: [], projects: [] } as never)
  time.advance(persistBatchMs); await flushPromises()
  assert.equal(disk.shared.size, 2)
  assert.equal(there.view(kernelsResource, null, undefined).state, "data", "the other tab reloaded the record the first one wrote")
  await here.purge()
  assert.equal(disk.shared.size, 0, "nothing of the person is left on disk")
  assert.equal(here.view(kernelsResource, null, undefined).state, "never-loaded")
  await flushPromises()
  assert.equal(there.view(kernelsResource, null, undefined).state, "never-loaded", "the other tab shows nothing of the previous person")
})

test("dp-S2 an account switch deletes the previous person's records and loads the new person's", async () => {
  const disk = memoryPersistence()
  disk.shared.set(JSON.stringify(["p1", "", "kernels", ""]), kernelRecord("p1", [entry("a", "Studio")]))
  disk.shared.set(JSON.stringify(["p2", "", "kernels", ""]), kernelRecord("p2", [entry("z", "Mine")]))
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, remembered: await disk.persistence.readAll("p1") })
  assert.equal(store.view(kernelsResource, null, undefined).state, "data")
  await store.settlePrincipal("p2")
  const view = store.view(kernelsResource, null, undefined)
  assert.ok(view.state === "data" && view.data[0]!.kernelId === "z" && view.data.length === 1)
  assert.deepEqual([...disk.shared.values()].map(record => record.principal), ["p2"], "only the current principal's records exist at rest")
})

test("dp-S2 what a first visit learns before Cloud names the person is written for them once it does", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const store = createDataStore({ principal: null, persistence: disk.persistence, ...time })
  store.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  time.advance(persistBatchMs * 2); await flushPromises()
  assert.equal(disk.shared.size, 0, "nobody to write it for yet")
  await store.settlePrincipal("p1")
  time.advance(persistBatchMs); await flushPromises()
  assert.deepEqual([...disk.shared.values()].map(record => record.principal), ["p1"])
})

test("dp-S2 writes are batched, sanitised and size-capped", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const big = defineResource<{ readonly rows: readonly string[]; readonly token?: string }, undefined>({ name: "test.big", scope: "cloud", params: noParams, cache: "persist", maxBytes: 100, schema: 1, revision: "cloud-directory", feed: null, owners: ["test"], sanitize: value => value as never, merge: (_, next) => next })
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, resources: [big, kernelsResource], ...time })
  store.put(kernelsResource, null, undefined, [entry("a", "A", { token: "do-not-store" }), entry("b", "B")] as never)
  store.put(kernelsResource, null, undefined, [entry("a", "A2"), entry("b", "B")] as never)
  assert.equal(disk.calls.filter(call => call.startsWith("write")).length, 0, "nothing is written until the batch is due")
  time.advance(persistBatchMs); await flushPromises()
  assert.deepEqual(disk.calls.filter(call => call.startsWith("write")), ["write:1"], "two puts of one record are one write")
  assert.ok(!JSON.stringify([...disk.shared.values()]).includes("do-not-store"))
  store.put(big, null, undefined, { rows: ["x".repeat(200)] })
  time.advance(persistBatchMs); await flushPromises()
  assert.equal(disk.shared.size, 1, "a record over its cap is not written")
  assert.equal(store.oversized(), 1)
  assert.equal(store.view(big, null, undefined).state, "data", "but it stays in memory")
})

test("dp-S2 a kernel Cloud no longer lists loses its records", () => {
  const store = createDataStore({ principal: "p1", persistence: null })
  const snapshot = { schema_version: 14, inventory_version: "i", structural_version: "s", activity_revision: "r", sessions: [], projects: [] } as never
  store.put(roomListResource, k("a"), undefined, snapshot)
  store.put(roomListResource, k("b"), undefined, snapshot)
  store.retainKernels(new Set(["a"]))
  assert.equal(store.view(roomListResource, k("a"), undefined).state, "data")
  assert.equal(store.view(roomListResource, k("b"), undefined).state, "never-loaded")
})

test("dp-S2 Room views are capped at 30 Rooms: the least recently written goes first, in memory and on disk", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, ...time })
  const view = (title: string) => ({ title, agents: [], transcripts: {} })
  for (let index = 0; index < 32; index++) { store.put(roomViewResource, k("a"), { roomId: `r${index}` }, view(`Room ${index}`)); time.advance(10) }
  assert.equal(store.holders(roomViewResource).length, roomViewLimit)
  assert.equal(store.view(roomViewResource, k("a"), { roomId: "r0" }).state, "never-loaded")
  assert.equal(store.view(roomViewResource, k("a"), { roomId: "r31" }).state, "data")
  time.advance(persistBatchMs); await flushPromises()
  assert.equal([...disk.shared.values()].filter(record => record.resource === "room.view").length, roomViewLimit)
})

test("dp-S2 eviction drops the least recently written records even when writes share the same timestamp", () => {
  const time = manualTime()
  const store = createDataStore({ principal: "p1", persistence: null, ...time })
  const view = (title: string) => ({ title, agents: [], transcripts: {} })
  for (let index = 0; index < roomViewLimit; index++) store.put(roomViewResource, k("a"), { roomId: `r${index}` }, view(`Room ${index}`))
  // Restating r0 in the same millisecond makes it the most recently written, so r1 is evicted next instead of r0 or the new record.
  store.put(roomViewResource, k("a"), { roomId: "r0" }, view("Room 0"))
  store.put(roomViewResource, k("a"), { roomId: `r${roomViewLimit}` }, view(`Room ${roomViewLimit}`))
  assert.equal(store.holders(roomViewResource).length, roomViewLimit)
  assert.equal(store.view(roomViewResource, k("a"), { roomId: "r0" }).state, "data", "the restated record stays")
  assert.equal(store.view(roomViewResource, k("a"), { roomId: "r1" }).state, "never-loaded", "the oldest untouched record is evicted")
  assert.equal(store.view(roomViewResource, k("a"), { roomId: `r${roomViewLimit}` }).state, "data", "the newly written record is not evicted")
  assert.equal(store.holders(roomViewResource)[0]!.params, roomViewResource.params.encode({ roomId: "r0" }), "holders keeps first-stored order")
  for (let index = 1; index <= roomViewLimit; index++) store.put(roomViewResource, k("a"), { roomId: `extra-${index}` }, view(`Extra ${index}`))
  assert.equal(store.view(roomViewResource, k("a"), { roomId: "r0" }).state, "never-loaded", "overflowing within one millisecond evicts the oldest record")
})

test("dp-S2 a Room view keeps the newest 50 blocks of each agent and drops live questions", () => {
  const store = createDataStore({ principal: "p1", persistence: null })
  const turn = (n: number) => ({ turn_id: `t${n}`, started_at_ms: n, user_prompt: { text: `prompt ${n}` }, entries: Array.from({ length: 10 }, (_, i) => ({ i })), blobs: [] })
  const agent = { id: "a1", name: "one", provider: "dev-stub", model: "m", unread: false, status: "idle", banners: [{ text: "live" }], interactions: [{ id: "q" }], decisions: [{ id: "d" }] }
  const view = { title: "Room", agents: [agent], transcripts: { a1: { turns: Array.from({ length: 20 }, (_, n) => turn(n)), cursor: null, paging: true, revision: "r", blobs: {}, blobErrors: { x: "y" }, loadingBlobs: ["z"], error: "oops" } } }
  store.put(roomViewResource, k("a"), { roomId: "r1" }, view as never)
  const held = store.view(roomViewResource, k("a"), { roomId: "r1" })
  assert.ok(held.state === "data")
  const transcript = held.data.transcripts.a1!
  assert.equal(transcript.turns.length, 5, "50 blocks of 10 entries")
  assert.equal(transcript.turns.at(-1)!.turn_id, "t19", "the newest turns stay")
  assert.deepEqual([transcript.paging, transcript.loadingBlobs, transcript.blobErrors, transcript.error], [false, [], {}, null])
  assert.deepEqual(held.data.agents[0], { id: "a1", name: "one", provider: "dev-stub", model: "m", unread: false, status: "idle", banners: [], interactions: [], decisions: [] })
})

const roomView = (title: string) => ({ title, agents: [], transcripts: {} })

test("dp-S2 r2 a sibling tab's queued batch is cancelled when the purge arrives, and the retired tab writes nothing more", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const tabs = new Set<(change: ExternalChange) => void>()
  const one = memoryPersistence(disk.shared, tabs), two = memoryPersistence(disk.shared, tabs)
  const here = createDataStore({ principal: "p1", persistence: one.persistence, ...time })
  const there = createDataStore({ principal: "p1", persistence: two.persistence, ...time })
  there.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  await here.purge()
  await flushPromises()
  time.advance(persistBatchMs * 2); await flushPromises()
  assert.equal(disk.shared.size, 0, "the batch the sibling had queued did not bring the previous person's record back")
  assert.equal(two.calls.filter(call => call.startsWith("write")).length, 0, "the sibling wrote nothing after the purge")
  there.put(roomViewResource, k("a"), { roomId: "r1" }, roomView("late") as never)
  time.advance(persistBatchMs * 2); await flushPromises()
  assert.equal(disk.shared.size, 0, "a late answer in the retired tab is not written either")
  assert.equal(there.view(roomViewResource, k("a"), { roomId: "r1" }).state, "never-loaded", "nor kept in memory for the next person")
})

test("dp-S2 r2 a late Room reply after sign-out neither shows nor writes, and the next sign-in starts clean", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, ...time })
  await store.purge()
  store.put(roomViewResource, k("a"), { roomId: "r1" }, roomView("Late reply") as never)
  store.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  await store.flush()
  time.advance(persistBatchMs * 2); await flushPromises()
  assert.equal(disk.shared.size, 0, "nothing is written for a signed-out owner (not by the timer, not by a pagehide flush)")
  assert.equal(store.view(roomViewResource, k("a"), { roomId: "r1" }).state, "never-loaded")
  await store.settlePrincipal("p2")
  assert.equal(store.holders(roomViewResource).length + store.holders(kernelsResource).length, 0, "the next person does not inherit the late reply")
  store.put(kernelsResource, null, undefined, [entry("z", "Mine") as never])
  time.advance(persistBatchMs); await flushPromises()
  assert.deepEqual([...disk.shared.values()].map(record => record.principal), ["p2"], "once an identity is settled again, writes are accepted for it")
})

test("dp-S2 r2 settling no one after a person was signed in retires the writer until a person is settled", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, ...time })
  await store.settlePrincipal(null)
  store.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  assert.equal(store.view(kernelsResource, null, undefined).state, "never-loaded", "an answer meant for the person who left is dropped")
})

test("dp-S2 r2 listeners hear that the owner's records were retired: account switch, sign-out and a sibling's purge", async () => {
  const disk = memoryPersistence()
  const tabs = new Set<(change: ExternalChange) => void>()
  const one = memoryPersistence(disk.shared, tabs), two = memoryPersistence(disk.shared, tabs)
  const here = createDataStore({ principal: "p1", persistence: one.persistence })
  const there = createDataStore({ principal: "p1", persistence: two.persistence })
  let heard = 0, heardThere = 0
  here.onRetired(() => { heard++ }); there.onRetired(() => { heardThere++ })
  await here.settlePrincipal("p1")
  assert.equal(heard, 0, "confirming the same person retires nothing")
  await here.settlePrincipal("p2")
  assert.equal(heard, 1, "another person")
  await flushPromises()
  assert.equal(heardThere, 1, "the sibling tab was told by the purge")
  await here.purge()
  assert.equal(heard, 2, "sign-out")
})

test("dp-S2 r4 listeners hear that a person was named after the records were retired, and only then", async () => {
  const store = createDataStore({ principal: "p1", persistence: null })
  let heard = 0
  store.onSettledAfterRetirement(() => { heard++ })
  await store.settlePrincipal("p2")
  assert.equal(heard, 0, "a switch is heard as a retirement, not as a settlement")
  await store.purge()
  await store.settlePrincipal(null)
  assert.equal(heard, 0, "nobody is not a person")
  await store.settlePrincipal("p3")
  assert.equal(heard, 1, "a person named after a purge")
  await store.settlePrincipal("p3")
  assert.equal(heard, 1)
})

for (const retirement of ["purge", "sign-out", "sibling purge", "switch", "switch back", "close"] as const) {
  for (const result of ["record", "missing"] as const) test(`external persistence ${result} read cannot cross ${retirement}`, async () => {
    const tabs = new Set<(change: ExternalChange) => void>()
    const shared = new Map<string, StoredRecord>()
    const here = memoryPersistence(shared, tabs), sibling = memoryPersistence(shared, tabs)
    let release!: () => void
    const held = new Promise<void>(resolve => { release = resolve })
    const old = kernelRecord("A", [entry("private-A", "Retired person's machine")])
    here.persistence.read = async () => { await held; return result === "record" ? old : undefined }
    const store = createDataStore({ principal: "A", persistence: here.persistence, remembered: [kernelRecord("A", [entry("initial", "Initial")])], ...manualTime() })
    await sibling.persistence.write([{ kind: "put", record: old }])
    if (retirement === "purge") await store.purge()
    else if (retirement === "sign-out") await store.settlePrincipal(null)
    else if (retirement === "sibling purge") await sibling.persistence.deleteExcept(null)
    else if (retirement === "close") store.close()
    else {
      await store.settlePrincipal("B")
      if (retirement === "switch back") await store.settlePrincipal("A")
      store.put(kernelsResource, null, undefined, [entry("current", "Current person's machine") as never])
    }
    const before = store.view(kernelsResource, null, undefined)
    const holders = store.holders(kernelsResource)
    let notified = 0
    const stop = store.subscribe(() => { notified++ })
    release(); await flushPromises()
    assert.equal(store.view(kernelsResource, null, undefined), before, "a retired read neither adopts A's record nor deletes the current record")
    assert.deepEqual(store.holders(kernelsResource), holders, "cross-kernel consumers see only the current principal's records")
    assert.equal(notified, 0, "settling the retired read does not redraw the new principal")
    stop(); store.close()
  })
}

// dataplane MULTITAB: a write still pending when a tab reloads is not reliably committed, so the reloaded tab drew the list before a change
// it (and the other tab) had already shown. A change is on disk well before a person can see it and press reload.
test("dataplane a change is written to the shared store within 50 ms of being shown", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, ...time })
  store.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  time.advance(50); await flushPromises()
  assert.equal(disk.shared.size, 1, "the record is on disk 50 ms after the change")
})

test("dp-S2 lazy-registered resources adopt deferred remembered records on first view and drop them on purge or retainKernels", async () => {
  const lazyResource = defineResource<{ readonly note: string }, undefined>({
    name: "test.lazy_panel", scope: "kernel", params: noParams, cache: "persist", maxBytes: 1024, schema: 1,
    revision: "kernel-request", feed: null, owners: ["app-view"],
    sanitize: value => typeof value === "object" && value !== null && typeof (value as { note?: unknown }).note === "string" ? { note: (value as { note: string }).note } : undefined,
    merge: (_, next) => next,
  })
  const remembered: StoredRecord = {
    principal: "p1", kernel: "k1", resource: lazyResource.name, params: "",
    data: { note: "saved-before-chunk-loaded" }, revision: "r1", fetchedAt: 10, confirmedAt: 10, schema: 1,
  }
  const store = createDataStore({ principal: "p1", persistence: null, remembered: [remembered] })
  assert.deepEqual(store.view(lazyResource, "k1" as KernelId, undefined), { state: "data", data: { note: "saved-before-chunk-loaded" }, fresh: false })

  const storePruned = createDataStore({ principal: "p1", persistence: null, remembered: [remembered] })
  storePruned.retainKernels(new Set(["k2"]))
  assert.deepEqual(storePruned.view(lazyResource, "k1" as KernelId, undefined), { state: "never-loaded" })

  const storePurged = createDataStore({ principal: "p1", persistence: null, remembered: [remembered] })
  await storePurged.purge()
  assert.deepEqual(storePurged.view(lazyResource, "k1" as KernelId, undefined), { state: "never-loaded" })
})

test("Row 670 store.holders overlays active predictions without persisting them and restores authority on clear or kernel drop", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const multi = defineResource<string, undefined>({
    name: "test.multi_setting", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256, schema: 1,
    revision: "kernel-feed", feed: null, owners: ["test"],
    sanitize: value => typeof value === "string" ? value : undefined,
    merge: (_, next) => next,
  })
  const store = createDataStore({ principal: "p1", persistence: disk.persistence, resources: [multi], ...time })
  store.put(multi, k("k1"), undefined, "confirmed")
  time.advance(persistBatchMs); await flushPromises()
  const beforeDisk = JSON.stringify([...disk.shared.values()])

  store.predict(multi, k("k1"), undefined, "predicted-k1")
  store.predict(multi, k("k2"), undefined, "predicted-k2")
  assert.deepEqual(store.holders(multi).map(holder => [holder.kernel, holder.data]), [["k1", "predicted-k1"], ["k2", "predicted-k2"]], "holders reads predictions for existing and new kernels")
  time.advance(persistBatchMs); await flushPromises()
  assert.equal(JSON.stringify([...disk.shared.values()]), beforeDisk, "predicted holders never reach disk")

  store.retainKernels(new Set(["k1"]))
  assert.deepEqual(store.holders(multi).map(holder => [holder.kernel, holder.data]), [["k1", "predicted-k1"]], "dropped kernels lose their predictions")

  store.predict(multi, k("k1"), undefined, undefined)
  assert.deepEqual(store.holders(multi).map(holder => [holder.kernel, holder.data]), [["k1", "confirmed"]], "clearing prediction restores confirmed value")
  store.close()
})

// Row 1225: two tabs of one person watch the same machine's Inbox. The second tab's answer was written to the shared store, and the first tab
// took that copy in place of the one its own feed had confirmed: no longer "confirmed here", while its feed (holding the same revision) had
// nothing more to say. Its Notification center waited for the machine forever.
test("row 1225 a sibling tab's copy of a record does not take away what this tab confirmed itself", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const tabs = new Set<(change: ExternalChange) => void>()
  const one = memoryPersistence(disk.shared, tabs), two = memoryPersistence(disk.shared, tabs)
  const first = createDataStore({ principal: "p1", persistence: one.persistence, ...time })
  const second = createDataStore({ principal: "p1", persistence: two.persistence, ...time })
  const inbox = { cards: [], mutes: [], appRules: [] }
  first.put(personInboxResource, k("a"), undefined, inbox, { revision: "r1" })
  time.advance(persistBatchMs); await flushPromises()
  const shown = second.view(personInboxResource, k("a"), undefined)
  assert.ok(shown.state === "data" && !shown.fresh, "the second tab shows the first tab's copy at once, not confirmed there yet")
  // The second tab's own feed answers; its copy is written to the shared store and the first tab hears of it.
  time.advance(1_000)
  second.put(personInboxResource, k("a"), undefined, inbox, { revision: "r1" })
  time.advance(persistBatchMs); await flushPromises()
  for (const [label, store] of [["first", first], ["second", second]] as const) {
    const view = store.view(personInboxResource, k("a"), undefined)
    assert.ok(view.state === "data" && view.fresh, `the ${label} tab still has the machine's Inbox confirmed`)
  }
  assert.equal(first.revision(personInboxResource, k("a"), undefined), "r1", "the first tab keeps the revision its feed confirmed")
  first.close(); second.close()
})

test("row 1225 a sibling's newer copy is shown and stays confirmed here; its older copy does not replace a newer one", async () => {
  const time = manualTime()
  const disk = memoryPersistence()
  const tabs = new Set<(change: ExternalChange) => void>()
  const one = memoryPersistence(disk.shared, tabs), two = memoryPersistence(disk.shared, tabs)
  const first = createDataStore({ principal: "p1", persistence: one.persistence, ...time })
  const second = createDataStore({ principal: "p1", persistence: two.persistence, ...time })
  first.put(kernelsResource, null, undefined, [entry("a", "Studio") as never])
  time.advance(persistBatchMs); await flushPromises()
  time.advance(1_000)
  second.put(kernelsResource, null, undefined, [entry("a", "Studio renamed") as never])
  time.advance(persistBatchMs); await flushPromises()
  const newer = first.view(kernelsResource, null, undefined)
  assert.ok(newer.state === "data" && newer.data[0]!.displayName === "Studio renamed" && newer.fresh, "the newer copy is shown, still confirmed")
  // An older record arrives late (a sibling's write that was still on its way): what this tab holds is newer and stays.
  const older = { ...[...disk.shared.values()][0]!, data: [entry("a", "Old name")], confirmedAt: 1, fetchedAt: 1 }
  disk.shared.set([...disk.shared.keys()][0]!, older)
  for (const tell of tabs) tell({ kind: "records", addresses: [older] })
  await flushPromises()
  const kept = first.view(kernelsResource, null, undefined)
  assert.ok(kept.state === "data" && kept.data[0]!.displayName === "Studio renamed" && kept.fresh, "an older copy never replaces a newer one")
  first.close(); second.close()
})
