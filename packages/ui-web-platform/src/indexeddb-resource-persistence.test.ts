// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { StoredRecord } from "@chariox/terminal-domain"
import { newPersonDocCopy, writePersonDoc } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import { FakeChannel, fakeIndexedDb } from "./fake-indexeddb.testing.js"
import { indexedDbPersonDocPersistence } from "./indexeddb-person-doc-persistence.js"
import { indexedDbResourcePersistence, personDocDatabase } from "./indexeddb-resource-persistence.js"

const record = (principal: string, kernel: string | null, resource: string, data: unknown, params = ""): StoredRecord => ({ principal, kernel, resource, params, data, revision: null, fetchedAt: 1, confirmedAt: 1, schema: 1 })

test("dp-S2 a kernel-scoped and a Cloud-scoped record are written, read back with their kernel intact, and never overwrite each other", async () => {
  const idb = fakeIndexedDb()
  const persistence = indexedDbResourcePersistence(idb.factory, () => null)
  await persistence.write([{ kind: "put", record: record("p1", null, "kernels", ["cloud"]) }, { kind: "put", record: record("p1", "k1", "room_list", { n: 1 }) }, { kind: "put", record: record("p1", "k2", "room_list", { n: 2 }) }])
  const all = await persistence.readAll("p1")
  assert.equal(all.length, 3)
  assert.equal(all.find(item => item.resource === "kernels")?.kernel, null, "a Cloud-scoped record keeps `kernel: null`")
  assert.deepEqual(all.filter(item => item.resource === "room_list").map(item => item.kernel).sort(), ["k1", "k2"])
  assert.deepEqual((await persistence.read({ principal: "p1", kernel: "k2", resource: "room_list", params: "" }))?.data, { n: 2 })
  assert.equal((await persistence.readAll("p2")).length, 0)
})

test("dp-S2 deleteExcept removes every record of another principal, or every record when nobody is signed in", async () => {
  const idb = fakeIndexedDb()
  const persistence = indexedDbResourcePersistence(idb.factory, () => null)
  await persistence.write([{ kind: "put", record: record("p1", null, "kernels", 1) }, { kind: "put", record: record("p2", null, "kernels", 2) }, { kind: "put", record: record("p2", "k", "room_list", 3) }])
  await persistence.deleteExcept("p2")
  assert.equal((await persistence.readAll("p1")).length, 0)
  assert.equal((await persistence.readAll("p2")).length, 2)
  await persistence.deleteExcept(null)
  assert.equal(idb.rows().size, 0)
})

test("dp-S2 a delete in a write batch removes the record", async () => {
  const idb = fakeIndexedDb()
  const persistence = indexedDbResourcePersistence(idb.factory, () => null)
  await persistence.write([{ kind: "put", record: record("p1", "k", "room_list", 1) }])
  await persistence.write([{ kind: "delete", address: { principal: "p1", kernel: "k", resource: "room_list", params: "" } }])
  assert.equal((await persistence.readAll("p1")).length, 0)
})

test("dp-S2 another tab is told what a tab wrote and what it purged", async () => {
  const idb = fakeIndexedDb()
  const writer = indexedDbResourcePersistence(idb.factory, name => new FakeChannel(name) as unknown as BroadcastChannel)
  const reader = indexedDbResourcePersistence(idb.factory, name => new FakeChannel(name) as unknown as BroadcastChannel)
  const heard: unknown[] = []
  reader.onExternalChange(change => heard.push(change))
  await writer.write([{ kind: "put", record: record("p1", null, "kernels", 1) }])
  await writer.deleteExcept(null)
  assert.deepEqual(heard, [{ kind: "records", addresses: [{ principal: "p1", kernel: null, resource: "kernels", params: "" }] }, { kind: "purged", keep: null }])
})

test("dp-S2 a browser without IndexedDB fails to read instead of pretending", async () => {
  const persistence = indexedDbResourcePersistence(undefined, () => null)
  await assert.rejects(persistence.readAll("p1"), /IndexedDB is not available/)
})

test("B2 the person document's copy is kept per principal beside the records, and goes with them at sign-out", async () => {
  const idb = fakeIndexedDb()
  const records = indexedDbResourcePersistence(idb.factory, () => null)
  const person = indexedDbPersonDocPersistence(personDocDatabase(idb.factory), () => null)
  const copy = (principal: string) => writePersonDoc(newPersonDocCopy(principal, "0123456789abcdef"), [{ path: "appearance.active", value: "nord" }], 5)
  await person.update("p1", stored => stored ?? copy("p1"))
  await person.update("p2", stored => stored ?? copy("p2"))
  assert.deepEqual((await person.read("p1"))?.entries.map(item => item.entry.path), ["appearance.active"])
  const updated = await person.update("p1", stored => writePersonDoc(stored!, [{ path: "appearance.active", value: "dracula" }], 6))
  assert.equal(updated.sequence, 2, "an update starts from the stored copy")
  await records.deleteExcept("p2")
  assert.equal(await person.read("p1"), undefined, "another person's copy is deleted with their records")
  assert.ok(await person.read("p2"))
  await records.deleteExcept(null)
  assert.equal(idb.rows("person").size, 0, "sign-out deletes every copy")
})

test("B2 a damaged stored copy reads as absent, and another tab hears of an update", async () => {
  const idb = fakeIndexedDb()
  const writer = indexedDbPersonDocPersistence(personDocDatabase(idb.factory), name => new FakeChannel(name) as unknown as BroadcastChannel)
  const reader = indexedDbPersonDocPersistence(personDocDatabase(idb.factory), name => new FakeChannel(name) as unknown as BroadcastChannel)
  const heard: string[] = []
  reader.onExternalChange(principal => heard.push(principal))
  await writer.update("p1", () => newPersonDocCopy("p1", "0123456789abcdef"))
  assert.deepEqual(heard, ["p1"])
  idb.rows("person").set(JSON.stringify("p1"), { principal: "p1", replica: "not-hex" })
  assert.equal(await reader.read("p1"), undefined)
})
