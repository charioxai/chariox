// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { fakeIndexedDb } from "./fake-indexeddb.testing.js"
import { indexedDbPersonAssetStore, personAssetDatabaseName } from "./indexeddb-person-asset-store.js"

const bytes = (...values: number[]) => Uint8Array.from(values)

test("B3 the person's files are kept by principal and sha256, read back byte for byte, deleted one by one or for everyone else", async () => {
  const idb = fakeIndexedDb()
  const store = indexedDbPersonAssetStore(idb.factory)
  await store.write("p1", "a".repeat(64), bytes(1, 2, 3))
  await store.write("p1", "b".repeat(64), bytes(4))
  await store.write("p2", "a".repeat(64), bytes(9))
  assert.deepEqual(await store.read("p1", "a".repeat(64)), bytes(1, 2, 3))
  assert.deepEqual(await store.read("p2", "a".repeat(64)), bytes(9), "the same file of two people is two rows")
  assert.equal(await store.read("p2", "b".repeat(64)), undefined)
  await store.delete("p1", "b".repeat(64))
  assert.equal(await store.read("p1", "b".repeat(64)), undefined)
  await store.deleteExcept("p2")
  assert.equal(await store.read("p1", "a".repeat(64)), undefined)
  assert.deepEqual([...idb.rows("files").keys()], [JSON.stringify(["p2", "a".repeat(64)])])
  await store.deleteExcept(null)
  assert.equal(idb.rows("files").size, 0, "sign-out deletes every file")
})

test("B3 a tab holding an older version of the files' database open: the store fails at once instead of waiting, and opens again later", async () => {
  const idb = fakeIndexedDb()
  // A page before this one (the fake takes a version below 1 for it) keeps the database open and never closes it on `versionchange`.
  const older = await new Promise<IDBDatabase>((resolve, reject) => {
    const request = idb.factory.open(personAssetDatabaseName, 0.5)
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })
  const store = indexedDbPersonAssetStore(idb.factory)
  const started = Date.now()
  await assert.rejects(store.read("p1", "a".repeat(64)), /older tab/)
  assert.ok(Date.now() - started < 1_000)
  older.close()
  await store.write("p1", "a".repeat(64), bytes(5))
  assert.deepEqual(await store.read("p1", "a".repeat(64)), bytes(5), "once the older tab is gone the database opens")
})
