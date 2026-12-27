// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelBrowserH264, type KernelId, type KernelToolLoading, type KernelUsageLimitResume, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "./data-context.js"
import { pollWhileVisible, type PageVisibility } from "../visible-poll.js"
import { useBrowserH264 } from "./use-browser-h264.js"
import { useToolLoading } from "./use-tool-loading.js"
import { useUsageLimitResume } from "./use-usage-limit-resume.js"

function captureScheduledDelays(t: test.TestContext): number[] {
  const delays: number[] = []
  const origSetTimeout = globalThis.setTimeout
  const origClearTimeout = globalThis.clearTimeout
  let nextId = 1
  const timers = new Map<number, { fn: (...args: unknown[]) => void; delay: number }>()
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number) => {
    const id = nextId++
    const ms = Number(delay ?? 0)
    delays.push(ms)
    timers.set(id, { fn, delay: ms })
    return id as unknown as ReturnType<typeof setTimeout>
  }) as unknown as typeof setTimeout
  globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
    timers.delete(id as unknown as number)
  }) as unknown as typeof clearTimeout
  t.after(() => {
    globalThis.setTimeout = origSetTimeout
    globalThis.clearTimeout = origClearTimeout
  })
  return delays
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) await Promise.resolve()
}

test("row 2677: useBrowserH264 polls every 60s when healthy and retries promptly on transient error", async t => {
  const delays = captureScheduledDelays(t)
  const store = createDataStore({ principal: null, persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let failOnce = false
  const service: KernelBrowserH264 = {
    read: async () => { if (failOnce) throw new Error("transient"); return true },
    write: async (_id, on) => on,
  }
  const kernelId = "k1" as KernelId
  function Probe() { useBrowserH264(service, kernelId); return null }

  await act(async () => {
    root.render(<DataProvider store={store}><Probe /></DataProvider>)
    await flushMicrotasks()
  })
  assert.equal(delays.at(-1), 60_000, "healthy idle H.264 poll must schedule at 60_000 ms")

  // Verify transient read failure uses fast retry floor (< 15_000 ms), not 60_000 ms
  delays.length = 0
  failOnce = true
  const k2 = "k2" as KernelId
  function FailProbe() { useBrowserH264(service, k2); return null }
  await act(async () => {
    root.render(<DataProvider store={store}><FailProbe /></DataProvider>)
    await flushMicrotasks()
  })
  const retryDelay = delays.at(-1) ?? 0
  assert.equal(retryDelay >= 3_500 && retryDelay <= 15_000, true, `transient failure retry delay should use ~5s floor, got ${retryDelay}`)
})

test("row 2677: useToolLoading polls every 60s when healthy and retries promptly on transient error", async t => {
  const delays = captureScheduledDelays(t)
  const store = createDataStore({ principal: null, persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let fail = false
  const service: KernelToolLoading = {
    supports: async () => true,
    read: async () => { if (fail) throw new Error("transient"); return { assistant: "upfront", roomAgent: "on_demand" } },
    write: async (_id, _target, mode) => mode,
  }
  const kernel = { id: "k1" as KernelId, connectivity: { state: "connected" } } as unknown as OutlineKernel
  function Probe() { useToolLoading(service, kernel); return null }

  await act(async () => {
    root.render(<DataProvider store={store}><Probe /></DataProvider>)
    await flushMicrotasks()
  })
  assert.equal(delays.at(-1), 60_000, "healthy idle tool-loading poll must schedule at 60_000 ms")

  delays.length = 0
  fail = true
  const kernel2 = { id: "k2" as KernelId, connectivity: { state: "connected" } } as unknown as OutlineKernel
  function FailProbe() { useToolLoading(service, kernel2); return null }
  await act(async () => {
    root.render(<DataProvider store={store}><FailProbe /></DataProvider>)
    await flushMicrotasks()
  })
  const retryDelay = delays.at(-1) ?? 0
  assert.equal(retryDelay >= 3_500 && retryDelay <= 15_000, true, `transient failure retry delay should use ~5s floor, got ${retryDelay}`)
})

test("row 2677: useUsageLimitResume polls every 60s when healthy and retries promptly on transient error", async t => {
  const delays = captureScheduledDelays(t)
  const store = createDataStore({ principal: null, persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let fail = false
  const service: KernelUsageLimitResume = {
    read: async () => { if (fail) throw new Error("transient"); return "ask" },
    write: async (_id, choice) => choice,
  }
  const kernelId = "k1" as KernelId
  function Probe() { useUsageLimitResume(service, kernelId); return null }

  await act(async () => {
    root.render(<DataProvider store={store}><Probe /></DataProvider>)
    await flushMicrotasks()
  })
  assert.equal(delays.at(-1), 60_000, "healthy idle auto-resume poll must schedule at 60_000 ms")

  delays.length = 0
  fail = true
  const k2 = "k2" as KernelId
  function FailProbe() { useUsageLimitResume(service, k2); return null }
  await act(async () => {
    root.render(<DataProvider store={store}><FailProbe /></DataProvider>)
    await flushMicrotasks()
  })
  const retryDelay = delays.at(-1) ?? 0
  assert.equal(retryDelay >= 3_500 && retryDelay <= 15_000, true, `transient failure retry delay should use ~5s floor, got ${retryDelay}`)
})

test("row 2677: pollWhileVisible uses retryFloorMs when tab returns visible after a failed read", async t => {
  const delays = captureScheduledDelays(t)
  let isVisible = true
  let clock = 10_000
  const listeners = new Set<() => void>()
  const visibility: PageVisibility = {
    visible: () => isVisible,
    onChange: listener => { listeners.add(listener); return () => listeners.delete(listener) },
  }
  const stop = pollWhileVisible(async () => { throw new Error("transient") }, {
    intervalMs: 60_000,
    retryFloorMs: 5_000,
    visibility,
    now: () => clock,
    random: () => 0.5,
  })
  t.after(stop)
  await flushMicrotasks()

  isVisible = false
  for (const listener of listeners) listener()
  clock += 6_000
  delays.length = 0
  isVisible = true
  for (const listener of listeners) listener()
  assert.equal(delays.at(-1), 0, "returning visible after retryFloorMs elapsed must retry immediately rather than waiting 60s")
})
