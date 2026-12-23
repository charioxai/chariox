// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "./store.js"
import type { KernelId } from "./platform/kernel-link.js"
import type { KernelItem, KernelsState } from "./navigator/kernels-store.js"
import { providerUsageForNavigator } from "./usage-navigator.js"

test("providerUsageForNavigator avoids flatMap/map/Object.entries allocations during reading and account identity updates", () => {
  const k1 = "k1" as KernelId
  const kernelItem = {
    id: k1,
    name: "box-1",
    connectivity: { state: "connected", protocol: 1012 },
    link: null,
  } as unknown as KernelItem
  const kernels = createStore<KernelsState>({
    order: [k1],
    byId: { [k1]: kernelItem },
    selected: k1,
  } as unknown as KernelsState)
  const agents = createStore({ byKernel: {} } as never)
  const directoryPhase = createStore({ state: "ready" } as never)
  const accountIdentities = createStore<Record<KernelId, string>>({ [k1]: "sig-1" } as Record<KernelId, string>)

  const storageData = new Map<string, string>()
  const storage = {
    read: <T,>(key: { name: string; parse: (s: string) => T | undefined }) => {
      const raw = storageData.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write: <T,>(key: { name: string; serialize: (v: T) => string }, value: T) => {
      storageData.set(key.name, key.serialize(value))
    },
    remove: (name: string) => { storageData.delete(name) },
  }

  const nav = providerUsageForNavigator(
    {
      kernels,
      agents,
      directoryPhase,
      accountIdentities,
      openViewLink: () => ({ send: async () => ({}), close() {} }) as never,
    },
    { storage: storage as never, principal: "user@example.com" },
  )
  nav.start()

  const origFlatMap = Array.prototype.flatMap
  const origEntries = Object.entries
  let flatMapCalls = 0
  let entriesCalls = 0
  Array.prototype.flatMap = function (this: unknown, ...args: Parameters<typeof origFlatMap>) {
    flatMapCalls++
    return origFlatMap.apply(this, args)
  } as typeof origFlatMap
  Object.entries = function (this: unknown, ...args: Parameters<typeof origEntries>) {
    entriesCalls++
    return origEntries.apply(this, args)
  } as typeof origEntries

  try {
    kernels.update(current => ({ ...current }))
    accountIdentities.update(() => ({ [k1]: "sig-2" } as Record<KernelId, string>))
    assert.equal(flatMapCalls, 0, "reconcile/reading should build accounts and error text without Array.prototype.flatMap")
    assert.equal(entriesCalls, 0, "accountsChanged() should iterate without Object.entries")
  } finally {
    Array.prototype.flatMap = origFlatMap
    Object.entries = origEntries
    nav.close()
  }
})
