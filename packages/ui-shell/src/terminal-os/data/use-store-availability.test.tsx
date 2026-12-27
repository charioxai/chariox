// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { DeviceLockState, KernelId, OutlineKernel } from "@chariox/terminal-domain"
import { createDataStore, deviceLockResource } from "@chariox/terminal-domain"
import { memoryStorage } from "../shell-test-support.js"
import { askAgainWhenMissed } from "./ask-again-when-missed.js"
import { DataProvider } from "./data-context.js"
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

test("row 2368: askAgainWhenMissed stops its poll on device_locked and resumes on unlock", async () => {
  let locked = true
  let stops = 0
  let starts = 0
  let onMissed: (() => void) | null = null
  const navigator = {
    onMissedEvents: (_id: KernelId, listener: (event: { readonly event: string }) => void) => {
      onMissed = () => listener({ event: "transport_resumed" })
      return () => { onMissed = null }
    },
  }
  const stopAll = askAgainWhenMissed(
    navigator,
    "phone-1" as KernelId,
    async () => {
      if (locked) throw Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true })
      return "ok"
    },
    run => {
      starts++
      void run().catch(() => {})
      return () => { stops++ }
    },
  )
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(starts, 1)
  assert.equal(stops, 1, "device_locked refusal stops the polling timer while locked")
  locked = false
  if (onMissed) (onMissed as () => void)()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(starts, 2, "missed-events unlock signal restarts the poll")
  stopAll()
})

test("row 2368: useReachableStores cancels its 60 s poll while the device lock screen is enforced and resumes on unlock", async t => {
  const storage = memoryStorage()
  const store = createDataStore({ principal: "user-1", persistence: null })
  const k1 = machine("phone-1", "connected")
  const lockState = (locked: boolean): DeviceLockState => ({
    pin_configured: true,
    locked,
    chariox_locked: locked,
    shell_locked: false,
    failed_attempts: 0,
    enforced_for_client: true,
    auto_lock_secs: 60,
    talk_while_locked: false,
    screen_blanked: false,
    notifications: [],
  })

  // Track active 60_000 ms poll timers created by pollWhileVisible.
  const realSetTimeout = globalThis.setTimeout
  const realClearTimeout = globalThis.clearTimeout
  const activePollTimers = new Set<ReturnType<typeof setTimeout>>()
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
    const handle = realSetTimeout(fn, delay, ...args)
    if (delay === 60_000) activePollTimers.add(handle)
    return handle
  }) as typeof setTimeout
  globalThis.clearTimeout = ((handle: ReturnType<typeof setTimeout>) => {
    activePollTimers.delete(handle)
    return realClearTimeout(handle)
  }) as typeof clearTimeout
  t.after(() => {
    globalThis.setTimeout = realSetTimeout
    globalThis.clearTimeout = realClearTimeout
  })

  let requests = 0
  const navigator = {
    onMissedEvents: () => () => {},
    requestKernel: async () => {
      requests++
      return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } }
    },
  } as never

  store.put(deviceLockResource, k1.id, undefined, lockState(false))
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let latest: readonly OutlineKernel[] = []
  function Harness({ machines }: { readonly machines: readonly OutlineKernel[] }) {
    latest = useReachableStores(navigator, machines, storage, "user-1")
    return <span data-store-count={String(latest.length)} />
  }

  await act(async () => { root.render(<DataProvider store={store}><Harness machines={[k1]} /></DataProvider>) })
  await settle()
  assert.equal(requests, 1)
  assert.equal(latest.length, 1)
  assert.equal(activePollTimers.size, 1, "unlocked machine arms its 60 s poll timer")

  // Engage the enforced device lock screen: the 60 s poll timer must cancel while keeping Store remembered.
  await act(async () => { store.put(deviceLockResource, k1.id, undefined, lockState(true)) })
  await settle()
  assert.equal(latest.length, 1, "locking keeps remembered Store icon stable")
  assert.equal(activePollTimers.size, 0, "enforced lock cancels the 60 s Store poll timer")
  assert.equal(requests, 1, "no Store RPC fired while locked")

  // Unlocking resumes Store availability checks immediately.
  await act(async () => { store.put(deviceLockResource, k1.id, undefined, lockState(false)) })
  await settle()
  assert.equal(requests, 2, "unlock resumes Store check")
  assert.equal(activePollTimers.size, 1, "unlocked machine re-arms its 60 s poll timer")
})
