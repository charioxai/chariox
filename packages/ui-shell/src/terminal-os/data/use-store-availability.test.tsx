// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"
import { memoryStorage } from "../shell-test-support.js"
import { useReachableStores } from "./use-store-availability.js"

function machine(id: string, state: "connected" | "reconnecting" | "offline" = "connected"): OutlineKernel {
  return {
    id: id as KernelId,
    name: "Personal phone",
    shared: false,
    connectivity: { state, protocol: 1041 },
    projects: [],
  } as unknown as OutlineKernel
}

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

test("row 1567: Store icon stays visible on reload before listStoreApps settles and never vanishes on transient RPC failure or reconnect", async t => {
  const storage = memoryStorage()
  const principal = "user-1"
  const k1 = machine("phone-1", "connected")

  let mode: "ok" | "throw" | "unconfigured" = "ok"
  let gate: Promise<void> | null = null
  const navigator = {
    onMissedEvents: () => () => {},
    requestKernel: async () => {
      if (gate) await gate
      if (mode === "throw") throw new Error("Timed out")
      if (mode === "unconfigured") {
        return { Store: { result: { kind: "not_configured", message: "No store configured" } } }
      }
      return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } }
    },
  } as never

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let latest: readonly OutlineKernel[] = []
  function Harness({ machines }: { readonly machines: readonly OutlineKernel[] }) {
    latest = useReachableStores(navigator, machines, storage, principal)
    return <span data-store-count={String(latest.length)} />
  }

  // 1. First load discovers the reachable store and remembers it.
  await act(async () => { root.render(<Harness machines={[k1]} />) })
  await settle()
  assert.equal(latest.length, 1, "store becomes available once catalog answers")

  // 2. Transient reconnect must NOT drop Store availability (otherwise 7 icons after Store shift).
  await act(async () => { root.render(<Harness machines={[machine("phone-1", "reconnecting")]} />) })
  assert.equal(latest.length, 1, "transient reconnect keeps Store icon in place")

  // 3. Reconnecting when listStoreApps transiently fails must NOT remove Store availability.
  mode = "throw"
  await act(async () => { root.render(<Harness machines={[machine("phone-1", "connected")]} />) })
  await settle()
  assert.equal(latest.length, 1, "transient listStoreApps failure keeps Store icon in place")

  // 4. Reload (fresh mount) shows Store on the very first frame before listStoreApps returns.
  await act(async () => root.unmount())
  let releaseGate!: () => void
  gate = new Promise<void>(resolve => { releaseGate = resolve })
  mode = "ok"
  const root2 = createRoot(host)
  t.after(async () => { await act(async () => root2.unmount()) })
  await act(async () => { root2.render(<Harness machines={[k1]} />) })
  assert.equal(latest.length, 1, "fresh page load shows Store immediately from remembered state before RPC resolves")
  releaseGate()
  await settle()
  assert.equal(latest.length, 1)

  // 5. Authoritative unconfigured store response removes Store cleanly.
  mode = "unconfigured"
  await act(async () => { root2.render(<Harness machines={[machine("phone-1", "reconnecting")]} />) })
  await act(async () => { root2.render(<Harness machines={[machine("phone-1", "connected")]} />) })
  await settle()
  assert.equal(latest.length, 0, "authoritative unconfigured store hides Store")
})

test("row 2621: four connected machines stay quiet with no 60s poll clock and update immediately when a machine's Store setting changes", async t => {
  const storage = memoryStorage()
  const machines = [machine("m1"), machine("m2"), machine("m3"), machine("m4")]
  const storeEnabled: Record<string, boolean> = { m1: true, m2: true, m3: true, m4: true }
  const requestsByMachine: Record<string, number> = { m1: 0, m2: 0, m3: 0, m4: 0 }
  const settingListeners = new Map<KernelId, Set<() => void>>()
  const refreshFlags: boolean[] = []

  const realSetTimeout = globalThis.setTimeout
  const realClearTimeout = globalThis.clearTimeout
  const scheduledLongTimers: number[] = []
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
    if (typeof delay === "number" && delay >= 10_000) scheduledLongTimers.push(delay)
    return realSetTimeout(fn, delay, ...args)
  }) as typeof setTimeout
  globalThis.clearTimeout = ((handle: ReturnType<typeof setTimeout>) => realClearTimeout(handle)) as typeof clearTimeout
  t.after(() => {
    globalThis.setTimeout = realSetTimeout
    globalThis.clearTimeout = realClearTimeout
  })

  const navigator = {
    onMissedEvents: () => () => {},
    onStoreSettingChanged: (kernelId: KernelId, listener: () => void) => {
      const set = settingListeners.get(kernelId) ?? new Set()
      set.add(listener)
      settingListeners.set(kernelId, set)
      return () => { set.delete(listener) }
    },
    requestKernel: async (kernelId: KernelId, req: { readonly Store?: { readonly refresh?: boolean } }) => {
      requestsByMachine[kernelId] = (requestsByMachine[kernelId] ?? 0) + 1
      refreshFlags.push(Boolean(req?.Store?.refresh))
      if (!storeEnabled[kernelId]) {
        return { Store: { result: { kind: "not_configured", message: "No Store is set up on this machine." } } }
      }
      return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } }
    },
  } as never

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let latest: readonly OutlineKernel[] = []
  function Harness() {
    latest = useReachableStores(navigator, machines, storage, "user-2621")
    return <span data-store-count={String(latest.length)} />
  }

  await act(async () => { root.render(<Harness />) })
  await settle()
  assert.deepEqual(requestsByMachine, { m1: 1, m2: 1, m3: 1, m4: 1 }, "initial open asks each connected machine exactly once")
  assert.equal(latest.length, 4, "all four machines show Store")
  assert.ok(refreshFlags.every(flag => !flag), "background availability check never forces a cache-bypass refresh")
  assert.equal(scheduledLongTimers.length, 0, "no periodic polling clock is scheduled over an idle 30-minute stay")

  // Switching m2's Store setting off notifies the page and hides m2's Store immediately.
  storeEnabled.m2 = false
  await act(async () => {
    for (const listener of [...settingListeners.get("m2" as KernelId) ?? []]) listener()
  })
  await settle()
  assert.equal(requestsByMachine.m2, 2, "Store setting change re-checks only the changed machine")
  assert.equal(requestsByMachine.m1, 1, "unchanged machines are not re-asked")
  assert.equal(latest.length, 3, "turning m2 Store off hides it immediately")

  // Switching m2's Store setting back on shows it again immediately.
  storeEnabled.m2 = true
  await act(async () => {
    for (const listener of [...settingListeners.get("m2" as KernelId) ?? []]) listener()
  })
  await settle()
  assert.equal(requestsByMachine.m2, 3, "turning m2 Store back on triggers one re-check")
  assert.equal(latest.length, 4, "m2 Store reappears immediately")
})

test("row 2621: a failed initial availability read retries with backoff without reconnect or setting change, then stops once authoritative", async t => {
  const storage = memoryStorage()
  const k1 = machine("m-retry")
  let calls = 0
  let shouldFail = true

  const realSetTimeout = globalThis.setTimeout
  const realClearTimeout = globalThis.clearTimeout
  const pendingRetries: { delay: number; fn: () => void }[] = []
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
    if (typeof delay === "number" && delay >= 1_000) {
      const entry = { delay, fn: () => fn(...args) }
      pendingRetries.push(entry)
      return entry as unknown as ReturnType<typeof setTimeout>
    }
    return realSetTimeout(fn, delay, ...args)
  }) as typeof setTimeout
  globalThis.clearTimeout = ((handle: ReturnType<typeof setTimeout>) => {
    const idx = pendingRetries.indexOf(handle as unknown as { delay: number; fn: () => void })
    if (idx >= 0) { pendingRetries.splice(idx, 1); return }
    return realClearTimeout(handle)
  }) as typeof clearTimeout
  t.after(() => {
    globalThis.setTimeout = realSetTimeout
    globalThis.clearTimeout = realClearTimeout
  })

  const navigator = {
    onMissedEvents: () => () => {},
    onStoreSettingChanged: () => () => {},
    requestKernel: async () => {
      calls += 1
      if (shouldFail) throw new Error("Temporary Store HTTP 503")
      return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } }
    },
  } as never

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let latest: readonly OutlineKernel[] = []
  function Harness() {
    latest = useReachableStores(navigator, [k1], storage, "user-retry")
    return <span data-store-count={String(latest.length)} />
  }

  // 1. Initial read fails: Store stays hidden, and a failure-only backoff retry is scheduled.
  await act(async () => { root.render(<Harness />) })
  await settle()
  assert.equal(calls, 1)
  assert.equal(latest.length, 0)
  assert.equal(pendingRetries.length, 1, "failed initial read must schedule a backoff retry")

  // 2. Retry succeeds without reconnect or Store setting change: Store appears and no further retry/poll timer is scheduled.
  shouldFail = false
  const retry = pendingRetries.shift()!
  await act(async () => { retry.fn() })
  await settle()
  assert.equal(calls, 2, "scheduled backoff retry re-checked Store availability")
  assert.equal(latest.length, 1, "Store becomes visible once retry gets an authoritative response")
  assert.equal(pendingRetries.length, 0, "no further timer is scheduled once an authoritative result arrives")
})
