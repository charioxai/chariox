// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// a local browser keeps one relay identity across reloads and tabs.
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserRoomDisplayClient } from "./browser-room-display-client.js"
import {
  loadBrowserRelayIdentity,
  loadTargetBrowserRelayIdentity,
  browserRelayKeyStore,
  localBrowserRelayKeyStore,
  replaceRevokedBrowserRelayIdentity,
  type BrowserRelayKeyStore,
} from "./browser-relay-identity.js"
import type { RelayKeypair } from "./relay-crypto.js"

// "" holds the page key; other entries hold a kernel's replacement key.
function memoryStore(): BrowserRelayKeyStore & { readonly values: Map<string, RelayKeypair> } {
  const values = new Map<string, RelayKeypair>()
  return {
    values,
    async get(target) { return values.get(target ?? "") },
    async add(value) {
      await new Promise(resolve => setImmediate(resolve))
      if (values.has("")) return false
      values.set("", value)
      return true
    },
    async replace(target, revoked, next) {
      await new Promise(resolve => setImmediate(resolve))
      const stored = values.get(target)
      if (!stored || stored.publicKeyBase64 === revoked.publicKeyBase64) values.set(target, next)
      return values.get(target)
    },
  }
}

function pageClient(store: BrowserRelayKeyStore) {
  return new BrowserRoomDisplayClient({
    relayIdentity: () => loadBrowserRelayIdentity(store),
    targetRelayIdentity: (targetRef) => loadTargetBrowserRelayIdentity(store, targetRef),
    replaceRevokedRelayIdentity: (revoked, targetRef) => replaceRevokedBrowserRelayIdentity(store, revoked, targetRef),
  })
}

// A minimal IndexedDB: one database, one store, transactions that run their queued
// requests in order and then complete, or abort on the first failing request.
function fakeIndexedDb(options: { readonly neverOpens?: boolean; readonly abortTransactions?: boolean } = {}) {
  const records = new Map<IDBValidKey, unknown>()
  let created = false
  let openDatabases = 0
  const factory = {
    open() {
      const request: Record<string, any> = {}
      if (options.neverOpens) return request
      setImmediate(() => {
        openDatabases++
        request.result = {
          createObjectStore: () => { created = true },
          close: () => { openDatabases-- },
          transaction: () => {
            const steps: Array<() => void> = []
            const transaction: Record<string, any> = { error: null }
            const fail = (name: string) => {
              transaction.error = Object.assign(new Error(name), { name })
              transaction.onerror?.()
              transaction.onabort?.()
            }
            setImmediate(() => {
              while (steps.length) {
                if (options.abortTransactions) return fail("AbortError")
                steps.shift()!()
                if (transaction.error) return
              }
              transaction.oncomplete?.()
            })
            const queue = (run: (request: Record<string, any>) => void) => {
              const request: Record<string, any> = {}
              steps.push(() => run(request))
              return request
            }
            transaction.objectStore = () => ({
              get: (key: IDBValidKey) => queue(request => { request.result = records.get(key); request.onsuccess?.() }),
              add: (value: unknown, key: IDBValidKey) => queue(() => records.has(key) ? fail("ConstraintError") : records.set(key, value)),
              put: (value: unknown, key: IDBValidKey) => queue(() => { records.set(key, value) }),
            })
            return transaction
          },
        }
        if (!created) request.onupgradeneeded?.()
        request.onsuccess?.()
      })
      return request
    },
  }
  return { factory: factory as unknown as IDBFactory, records, openDatabases: () => openDatabases }
}

test("local browser reloads reuse one stored non-extractable relay key", async () => {
  const store = memoryStore()
  const thumbprints = new Set<string>()
  for (let reload = 0; reload < 5; reload++) {
    const client = new BrowserRoomDisplayClient({ relayIdentity: () => loadBrowserRelayIdentity(store) })
    const binding = await client.binding()
    assert.equal(binding.publicKeyPersistence, undefined)
    thumbprints.add(binding.publicKeyThumbprint)
    assert.equal((await client.runtimeRelayKeypair()).privateKey.extractable, false)
  }
  assert.equal(thumbprints.size, 1)
  assert.equal(store.values.size, 1)
})

test("concurrently opened tabs converge on the first stored key", async () => {
  const store = memoryStore()
  const identities = await Promise.all(Array.from({ length: 3 }, () => loadBrowserRelayIdentity(store)))
  assert.equal(new Set(identities.map(identity => identity.keypair.publicKeyBase64)).size, 1)
})

test("an unusable key store falls back to a declared ephemeral key", async () => {
  const broken: BrowserRelayKeyStore = { get: async () => { throw new Error("blocked") }, add: async () => true, replace: async () => undefined }
  assert.equal(await loadTargetBrowserRelayIdentity(broken, "kernel-a"), undefined)
  const client = new BrowserRoomDisplayClient({ relayIdentity: () => loadBrowserRelayIdentity(broken) })
  assert.equal((await client.binding()).publicKeyPersistence, "ephemeral")
  // Hosted pages keep a per-page key; their Cloud grants are session-bound.
  assert.equal(localBrowserRelayKeyStore({ hostname: "app.example.test" }, {} as IDBFactory), null)
  assert.notEqual(localBrowserRelayKeyStore({ hostname: "127.0.0.1" }, {} as IDBFactory), null)
  assert.equal(localBrowserRelayKeyStore({ hostname: "localhost" }, undefined), null)
})

test("IndexedDB key store converges tabs, replaces a revoked key once per kernel and closes", async () => {
  const idb = fakeIndexedDb()
  const store = localBrowserRelayKeyStore({ hostname: "localhost" }, idb.factory)!
  const tabs = await Promise.all(Array.from({ length: 3 }, () => loadBrowserRelayIdentity(store)))
  assert.equal(new Set(tabs.map(tab => tab.keypair.publicKeyBase64)).size, 1)
  assert.equal(tabs[0]!.persistence, "stored")
  assert.equal(await store.add(tabs[0]!.keypair), false) // ConstraintError: a key is already stored.
  const replacements = await Promise.all(tabs.map(tab => replaceRevokedBrowserRelayIdentity(store, tab, "kernel-a")))
  assert.equal(new Set(replacements.map(next => next.keypair.publicKeyBase64)).size, 1)
  assert.notEqual(replacements[0]!.keypair.publicKeyBase64, tabs[0]!.keypair.publicKeyBase64)
  assert.equal(replacements[0]!.keypair.privateKey.extractable, false)
  assert.equal((await loadTargetBrowserRelayIdentity(store, "kernel-a"))?.keypair.publicKeyBase64, replacements[0]!.keypair.publicKeyBase64)
  // The page key, and so every other kernel's key, is unchanged.
  assert.equal((await loadBrowserRelayIdentity(store)).keypair.publicKeyBase64, tabs[0]!.keypair.publicKeyBase64)
  assert.equal(await loadTargetBrowserRelayIdentity(store, "kernel-b"), undefined)
  assert.equal(idb.openDatabases(), 0)
})

test("an aborted or never-settling IndexedDB falls back to an ephemeral key", async () => {
  const aborted = localBrowserRelayKeyStore({ hostname: "127.0.0.1" }, fakeIndexedDb({ abortTransactions: true }).factory)!
  await assert.rejects(aborted.get(), { name: "AbortError" })
  assert.equal((await loadBrowserRelayIdentity(aborted)).persistence, "ephemeral")
  const hung = localBrowserRelayKeyStore({ hostname: "127.0.0.1" }, fakeIndexedDb({ neverOpens: true }).factory, 20)!
  await assert.rejects(hung.get(), /timed out/)
  assert.equal((await loadBrowserRelayIdentity(hung)).persistence, "ephemeral")
})

test("a key revoked on one kernel is replaced once for that kernel only", async () => {
  const store = memoryStore()
  const tabs = [0, 1].map(() => pageClient(store))
  const revoked = await tabs[0]!.binding("kernel-a")
  assert.equal((await tabs[1]!.binding("kernel-b")).publicKeyThumbprint, revoked.publicKeyThumbprint)
  const [first, second] = await Promise.all(tabs.flatMap(tab => [
    tab.replaceRevokedIdentity(revoked.publicKeyThumbprint, "kernel-a"),
    tab.replaceRevokedIdentity(revoked.publicKeyThumbprint, "kernel-a"),
  ]))
  assert.notEqual(first!.publicKeyThumbprint, revoked.publicKeyThumbprint)
  assert.equal(second!.publicKeyThumbprint, first!.publicKeyThumbprint)
  for (const tab of tabs) {
    // Kernel A's bootstraps, requests and displays use the replacement...
    assert.equal((await tab.binding("kernel-a")).publicKeyThumbprint, first!.publicKeyThumbprint)
    assert.equal((await tab.runtimeRelayKeypair("kernel-a")).publicKeyBase64, first!.viewerPublicKey)
    // ...while kernel B and the default target keep the key B already granted.
    assert.equal((await tab.binding("kernel-b")).publicKeyThumbprint, revoked.publicKeyThumbprint)
    assert.equal((await tab.runtimeRelayKeypair("kernel-b")).publicKeyBase64, revoked.viewerPublicKey)
    assert.equal((await tab.binding()).publicKeyThumbprint, revoked.publicKeyThumbprint)
  }
  assert.deepEqual([...store.values.keys()].sort(), ["", "kernel-a"])
  // A reload keeps both: A's replacement for A, the page key for B. Neither re-pairs.
  const reloaded = pageClient(store)
  assert.equal((await reloaded.binding("kernel-a")).publicKeyThumbprint, first!.publicKeyThumbprint)
  assert.equal((await reloaded.binding("kernel-b")).publicKeyThumbprint, revoked.publicKeyThumbprint)
  // A reloaded tab that still reports the page key for A converges on the stored replacement.
  assert.equal((await reloaded.replaceRevokedIdentity(revoked.publicKeyThumbprint, "kernel-a")).publicKeyThumbprint, first!.publicKeyThumbprint)
})

test("WT-02 the self-hosted page keeps one relay key across reloads on a non-loopback origin", async () => {
  const idb = fakeIndexedDb()
  const thumbprints = new Set<string>()
  for (let reload = 0; reload < 3; reload++) {
    const client = new BrowserRoomDisplayClient({ relayIdentity: () => loadBrowserRelayIdentity(browserRelayKeyStore(idb.factory)) })
    const binding = await client.binding()
    assert.equal(binding.publicKeyPersistence, undefined)
    thumbprints.add(binding.publicKeyThumbprint)
  }
  assert.equal(thumbprints.size, 1)
  // The hosted Cloud page still keeps a per-page key.
  assert.equal(localBrowserRelayKeyStore({ hostname: "terminal.example.org" }, idb.factory), null)
  assert.equal(browserRelayKeyStore(undefined), null)
})

test("browserRelayKeyStore clears its timeout when factory.open throws synchronously and rejects with an Error when request.error is null", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const throwingFactory = {
    open() { throw new Error("indexeddb_disabled") },
  } as unknown as IDBFactory
  const storeA = browserRelayKeyStore(throwingFactory, 60_000)!
  await assert.rejects(() => storeA.get(), /indexeddb_disabled/)

  const nullErrorFactory = {
    open() {
      const request = { error: null } as unknown as IDBOpenDBRequest
      queueMicrotask(() => request.onerror?.(new Event("error")))
      return request
    },
  } as unknown as IDBFactory
  const storeB = browserRelayKeyStore(nullErrorFactory, 60_000)!
  await assert.rejects(() => storeB.get(), /browser key store open failed/)

  // Advancing past the 60s timeout must not fail or double-settle.
  t.mock.timers.tick(60_000)
})
