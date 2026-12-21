// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ResourcePersistence, StoredRecord } from "@chariox/terminal-domain"
import { fakeIndexedDb } from "./fake-indexeddb.testing.js"
import { indexedDbResourcePersistence, resourceDatabaseName } from "./indexeddb-resource-persistence.js"
import { readRememberedRecords } from "./remembered-records.js"

const record: StoredRecord = { principal: "p", kernel: null, resource: "kernels", params: "", data: [], revision: null, fetchedAt: 1, confirmedAt: 1, schema: 1 }
const persistence = (read: (principal: string) => Promise<readonly StoredRecord[]>): ResourcePersistence => ({ readAll: read, read: async () => undefined, write: async () => {}, deleteExcept: async () => {}, onExternalChange: () => () => {} })

test("dp-S2 the last person's records are read before the first render, and nobody signed in reads nothing", async () => {
  assert.deepEqual(await readRememberedRecords("p", persistence(async principal => principal === "p" ? [record] : [])), [record])
  let asked = false
  assert.deepEqual(await readRememberedRecords(null, persistence(async () => { asked = true; return [record] })), [])
  assert.equal(asked, false, "no database is opened for nobody")
})

test("dp-S2 a browser that cannot open its database starts empty, quietly", async () => {
  assert.deepEqual(await readRememberedRecords("p", persistence(async () => { throw new Error("blocked") })), [])
})

test("readRememberedRecords skips persistence construction when signed out and catches synchronous factory throws", async () => {
  let factoryCalls = 0
  const failingFactory = (): ResourcePersistence => {
    factoryCalls += 1
    throw new DOMException("The operation is insecure.", "SecurityError")
  }
  assert.deepEqual(await readRememberedRecords(null, undefined, failingFactory), [])
  assert.equal(factoryCalls, 0, "persistence factory must not run when principal is null")
  assert.deepEqual(await readRememberedRecords("p", undefined, failingFactory), [])
  assert.equal(factoryCalls, 1, "synchronous factory throws must fall back quietly to []")
})

test("B2 a tab of the page before the upgrade holds the database open at version 1: startup reads nothing remembered at once instead of waiting for that tab", async () => {
  const idb = fakeIndexedDb()
  // The page before the person document opens version 1, keeps it for its whole life and never closes it on `versionchange`.
  const older = await new Promise<IDBDatabase>((resolve, reject) => {
    const request = idb.factory.open(resourceDatabaseName, 1)
    request.onupgradeneeded = () => { request.result.createObjectStore("records", { keyPath: ["principal", "kernelKey", "resource", "params"] }) }
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })
  const persistence = indexedDbResourcePersistence(idb.factory, () => null)
  let timer: ReturnType<typeof setTimeout> | undefined
  const outcome = await Promise.race([readRememberedRecords("p", persistence), new Promise(resolve => { timer = setTimeout(resolve, 1_000, "startup still waiting") })])
  clearTimeout(timer)
  assert.deepEqual(outcome, [], "nothing remembered, at once")
  assert.equal(idb.version(), 1, "the upgrade waits for the older tab")
  older.close()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.equal(idb.version(), 2, "the older tab closed: the upgrade went through")
  assert.equal(idb.openConnections(), 0, "the connection that came too late for startup closed itself")
  await persistence.write([{ kind: "put", record }])
  assert.deepEqual(await readRememberedRecords("p", persistence), [record], "the next read opens the upgraded database")
  // This page's own connection gives way to a later page's upgrade.
  let blocked = false
  await new Promise<void>((resolve, reject) => {
    const request = idb.factory.open(resourceDatabaseName, 3)
    request.onblocked = () => { blocked = true }
    request.onsuccess = () => { request.result.close(); resolve() }
    request.onerror = () => reject(request.error)
  })
  assert.equal(blocked, false, "a later page's upgrade is not blocked by this one")
})
