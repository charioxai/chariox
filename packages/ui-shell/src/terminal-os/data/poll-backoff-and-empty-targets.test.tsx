// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/" })
Object.defineProperty(globalThis, "window", { value: dom.window, configurable: true })
Object.defineProperty(globalThis, "document", { value: dom.window.document, configurable: true })
Object.defineProperty(globalThis, "HTMLElement", { value: dom.window.HTMLElement, configurable: true })
Object.defineProperty(globalThis, "Node", { value: dom.window.Node, configurable: true })
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", { value: true, configurable: true })

import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelAccessGrantsService, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { setPageScreenBlanked } from "../page-screen-blank.js"
import { DataProvider } from "./data-context.js"
import { useAgentAccess } from "./use-agent-access.js"
import { useNotificationSources, type SourcesInventory } from "./use-notification-sources.js"

function connectedKernel(id: string, protocol = 9999): OutlineKernel {
  return {
    id: id as KernelId,
    name: id,
    connectivity: { state: "connected", protocol },
    projects: [],
  } as unknown as OutlineKernel
}

function offlineKernel(id: string): OutlineKernel {
  return {
    id: id as KernelId,
    name: id,
    connectivity: { state: "offline" },
    projects: [],
  } as unknown as OutlineKernel
}

async function flushMicrotasks(rounds = 6) {
  for (let i = 0; i < rounds; i += 1) await Promise.resolve()
}

test("row 2766: useNotificationSources skips 5s polling when zero watcher kernels are connected", async () => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const realSetTimeout = globalThis.setTimeout
  let scheduledTimers = 0
  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    globalThis.setTimeout = ((...args: Parameters<typeof setTimeout>) => {
      scheduledTimers += 1
      return realSetTimeout(...args)
    }) as typeof setTimeout

    let emptyReads = 0
    const emptyNav = {
      requestKernel: async () => { emptyReads += 1; return {} },
    } as unknown as Navigator

    function EmptyProbe() {
      useNotificationSources(emptyNav, [offlineKernel("k-off")])
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><EmptyProbe /></DataProvider>)
    })
    await flushMicrotasks()
    globalThis.setTimeout = realSetTimeout
    assert.equal(emptyReads, 0, "offline outline must issue zero kernel reads")
    assert.equal(scheduledTimers, 0, "useNotificationSources must not start a 5s polling timer when zero watcher kernels are connected")
  } finally {
    globalThis.setTimeout = realSetTimeout
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: useNotificationSources backs off on consecutive kernel read failures instead of hammering every 5s", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
    let reads = 0
    const failingNav = {
      requestKernel: async () => {
        reads += 1
        throw new Error("kernel unreachable")
      },
    } as unknown as Navigator

    function FailProbe() {
      useNotificationSources(failingNav, [connectedKernel("k1")])
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><FailProbe /></DataProvider>)
    })
    await flushMicrotasks()
    assert.equal(reads, 1, "initial read fires immediately")

    for (let step = 0; step < 12; step += 1) {
      await act(async () => {
        t.mock.timers.tick(5_000)
        await flushMicrotasks()
      })
    }
    assert.equal(reads <= 8, true, `useNotificationSources must back off on repeated failures instead of hammering every 5s (got ${reads} reads in 60s)`)
  } finally {
    t.mock.timers.reset()
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: useAgentAccess skips 5s polling when zero eligible kernels exist", async () => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const realSetTimeout = globalThis.setTimeout
  let scheduledTimers = 0
  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    globalThis.setTimeout = ((...args: Parameters<typeof setTimeout>) => {
      scheduledTimers += 1
      return realSetTimeout(...args)
    }) as typeof setTimeout

    const emptyService: KernelAccessGrantsService = {
      list: async () => [],
      revoke: async () => {},
    }
    function EmptyProbe() {
      useAgentAccess([offlineKernel("k-off")], emptyService, 5_000)
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><EmptyProbe /></DataProvider>)
    })
    await flushMicrotasks()
    globalThis.setTimeout = realSetTimeout
    assert.equal(scheduledTimers, 0, "useAgentAccess must not start a 5s polling timer when zero eligible kernels exist")
  } finally {
    globalThis.setTimeout = realSetTimeout
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: useAgentAccess backs off on repeated read failures instead of hammering every 5s", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
    let failReads = 0
    const failingService: KernelAccessGrantsService = {
      list: async () => {
        failReads += 1
        throw new Error("kernel unavailable")
      },
      revoke: async () => {},
    }
    function FailProbe() {
      useAgentAccess([connectedKernel("k1")], failingService, 5_000)
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><FailProbe /></DataProvider>)
    })
    await flushMicrotasks()
    assert.equal(failReads, 1)
    for (let step = 0; step < 12; step += 1) {
      await act(async () => {
        t.mock.timers.tick(5_000)
        await flushMicrotasks()
      })
    }
    assert.equal(failReads <= 8, true, `useAgentAccess must back off on repeated failures instead of hammering every 5s (got ${failReads} reads in 60s)`)
  } finally {
    t.mock.timers.reset()
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: useAgentAccess pauses 400ms passkey-feed retry while tab is hidden or phone screen is blanked and resumes on wake", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  let vis: DocumentVisibilityState = "visible"
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => vis })
  setPageScreenBlanked(false)

  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
    let pendingReads = 0
    let ready = false
    const pendingService: KernelAccessGrantsService = {
      list: async () => {
        pendingReads += 1
        if (!ready) throw new Error("Kernel access is not available on this connection yet.")
        return []
      },
      revoke: async () => {},
    }
    function PendingProbe() {
      useAgentAccess([connectedKernel("k2")], pendingService, 0)
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><PendingProbe /></DataProvider>)
    })
    await flushMicrotasks()
    assert.equal(pendingReads, 1)

    // Hide document before 400 ms retry fires: must cancel retry and make 0 reads while hidden.
    vis = "hidden"
    document.dispatchEvent(new window.Event("visibilitychange"))
    await act(async () => {
      t.mock.timers.tick(2_000)
      await flushMicrotasks()
    })
    assert.equal(pendingReads, 1, "passkey-feed retry must not fire while document is hidden")

    // Return visible: deferred retry fires.
    vis = "visible"
    document.dispatchEvent(new window.Event("visibilitychange"))
    await act(async () => {
      t.mock.timers.tick(500)
      await flushMicrotasks()
    })
    assert.equal(pendingReads, 2, "returning visible must resume deferred passkey-feed retry")

    // Blank phone screen before next 400 ms retry fires: must cancel retry and make 0 reads while blanked.
    setPageScreenBlanked(true)
    await act(async () => {
      t.mock.timers.tick(2_000)
      await flushMicrotasks()
    })
    assert.equal(pendingReads, 2, "passkey-feed retry must not fire while phone screen is blanked")

    // Wake phone screen: retry fires and succeeds cleanly.
    ready = true
    setPageScreenBlanked(false)
    await act(async () => {
      t.mock.timers.tick(500)
      await flushMicrotasks()
    })
    assert.equal(pendingReads, 3, "waking phone screen must resume deferred passkey-feed retry")
  } finally {
    t.mock.timers.reset()
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: one failing kernel backs off alone without slowing healthy kernels in useNotificationSources", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
    let badReads = 0
    let okReads = 0
    const nav = {
      requestKernel: async (kernelId: KernelId) => {
        if (kernelId === ("k-bad" as KernelId)) {
          badReads += 1
          throw new Error("failing machine")
        }
        okReads += 1
        return { Watchers: { watchers: [], followers: [] } }
      },
    } as unknown as Navigator

    function MultiProbe() {
      useNotificationSources(nav, [connectedKernel("k-bad"), connectedKernel("k-ok")])
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><MultiProbe /></DataProvider>)
    })
    await flushMicrotasks()
    assert.equal(badReads, 1)
    assert.equal(okReads, 1)

    for (let step = 0; step < 12; step += 1) {
      await act(async () => {
        t.mock.timers.tick(5_000)
        await flushMicrotasks()
      })
    }
    assert.equal(badReads <= 8, true, `failing kernel must back off (got ${badReads} reads in 60s)`)
    assert.equal(okReads >= 12, true, `healthy kernel must keep 5s cadence while another kernel fails (got ${okReads} reads in 60s)`)
  } finally {
    t.mock.timers.reset()
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: one failing kernel backs off alone without slowing healthy kernels in useAgentAccess", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
    let badReads = 0
    let okReads = 0
    const service: KernelAccessGrantsService = {
      list: async (kernelId: KernelId) => {
        if (kernelId === ("k-bad" as KernelId)) {
          badReads += 1
          throw new Error("failing machine")
        }
        okReads += 1
        return []
      },
      revoke: async () => {},
    }

    function MultiProbe() {
      useAgentAccess([connectedKernel("k-bad"), connectedKernel("k-ok")], service, 5_000)
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><MultiProbe /></DataProvider>)
    })
    await flushMicrotasks()
    assert.equal(badReads, 1)
    assert.equal(okReads, 1)

    for (let step = 0; step < 12; step += 1) {
      await act(async () => {
        t.mock.timers.tick(5_000)
        await flushMicrotasks()
      })
    }
    assert.equal(badReads <= 8, true, `failing kernel must back off (got ${badReads} reads in 60s)`)
    assert.equal(okReads >= 12, true, `healthy kernel must keep 5s cadence while another kernel fails (got ${okReads} reads in 60s)`)
  } finally {
    t.mock.timers.reset()
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})

test("row 2766: useNotificationSources stays loading when machine A answers empty while machine B is still in flight, then shows B's source", async () => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" })
  setPageScreenBlanked(false)

  const store = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  try {
    let resolveB!: (value: Record<string, unknown>) => void
    const bPending = new Promise<Record<string, unknown>>(resolve => { resolveB = resolve })
    const nav = {
      requestKernel: async (kernelId: KernelId) => {
        if (kernelId === ("k-a" as KernelId)) return { Watchers: { watchers: [], followers: [] } }
        return bPending
      },
    } as unknown as Navigator

    let latestInventory: SourcesInventory | null = null
    function InventoryProbe() {
      latestInventory = useNotificationSources(nav, [connectedKernel("k-a"), connectedKernel("k-b")]).inventory
      return null
    }
    await act(async () => {
      root.render(<DataProvider store={store}><InventoryProbe /></DataProvider>)
    })
    await act(async () => { await flushMicrotasks() })
    assert.equal(latestInventory, null, "empty answer from machine A while machine B is still reading must keep inventory null")

    resolveB({ Watchers: { watchers: [{ watcher_id: "w-b1" }], followers: [] } })
    await act(async () => { await flushMicrotasks() })
    assert.ok(latestInventory !== null, "once machine B answers with a source, inventory must be shown")
    assert.deepEqual(
      (latestInventory as SourcesInventory).watchers.map(entry => `${entry.kernelId}:${entry.watcher.watcher_id}`),
      ["k-b:w-b1"],
    )
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
  }
})
