// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelBrowserH264, type KernelId, type KernelToolLoading, type KernelUsageLimitResume, type OutlineKernel } from "@chariox/terminal-domain"
import { PanelVisibilityProvider } from "../panel-visibility.js"
import { DataProvider } from "./data-context.js"
import { useBrowserH264 } from "./use-browser-h264.js"
import { useToolLoading } from "./use-tool-loading.js"
import { useUsageLimitResume } from "./use-usage-limit-resume.js"

Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", { value: true, configurable: true })

function captureTimers(t: test.TestContext) {
  const active = new Map<number, { fn: (...args: unknown[]) => void; delay: number }>()
  const delays: number[] = []
  const origSetTimeout = globalThis.setTimeout
  const origClearTimeout = globalThis.clearTimeout
  let nextId = 1
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number) => {
    const id = nextId++
    const ms = Number(delay ?? 0)
    delays.push(ms)
    active.set(id, { fn, delay: ms })
    return id as unknown as ReturnType<typeof setTimeout>
  }) as unknown as typeof setTimeout
  globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
    active.delete(id as unknown as number)
  }) as unknown as typeof clearTimeout
  t.after(() => {
    globalThis.setTimeout = origSetTimeout
    globalThis.clearTimeout = origClearTimeout
  })
  return {
    active,
    delays,
    fireNext: () => {
      const first = active.entries().next()
      if (first.done) return false
      const [id, entry] = first.value
      active.delete(id)
      entry.fn()
      return true
    },
  }
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) await Promise.resolve()
}

test("row 2677: useBrowserH264 keeps main 5s cadence while visible, stops when panel is hidden, and resumes when shown", async t => {
  const timers = captureTimers(t)
  const store = createDataStore({ principal: null, persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let reads = 0
  const service: KernelBrowserH264 = {
    read: async () => { reads += 1; return true },
    write: async (_id, on) => on,
  }
  const kernelId = "k1" as KernelId
  function Probe() { useBrowserH264(service, kernelId); return null }
  function Harness({ visible }: { readonly visible: boolean }) {
    return <DataProvider store={store}><PanelVisibilityProvider visible={visible}><Probe /></PanelVisibilityProvider></DataProvider>
  }

  await act(async () => { root.render(<Harness visible={true} />); await flushMicrotasks() })
  assert.equal(reads, 1)
  assert.equal(timers.delays.at(-1), 5_000, "visible H.264 poll must keep main's 5000 ms cadence")
  assert.equal(timers.active.size, 1)

  await act(async () => { root.render(<Harness visible={false} />); await flushMicrotasks() })
  assert.equal(timers.active.size, 0, "hidden panel must cancel pending H.264 poll timers")
  assert.equal(reads, 1)

  await act(async () => { root.render(<Harness visible={true} />); await flushMicrotasks() })
  assert.equal(timers.active.size, 1, "returning panel visible must reschedule H.264 polling")
  await act(async () => { assert.equal(timers.fireNext(), true); await flushMicrotasks() })
  assert.equal(reads, 2)
  assert.equal(timers.delays.at(-1), 5_000)
})

test("row 2677: useToolLoading keeps main 5s cadence while visible, stops when panel is hidden, and resumes when shown", async t => {
  const timers = captureTimers(t)
  const store = createDataStore({ principal: null, persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let reads = 0
  const service: KernelToolLoading = {
    supports: async () => true,
    read: async () => { reads += 1; return { assistant: "upfront", roomAgent: "on_demand" } },
    write: async (_id, _target, mode) => mode,
  }
  const kernel = { id: "k1" as KernelId, connectivity: { state: "connected" } } as unknown as OutlineKernel
  function Probe() { useToolLoading(service, kernel); return null }
  function Harness({ visible }: { readonly visible: boolean }) {
    return <DataProvider store={store}><PanelVisibilityProvider visible={visible}><Probe /></PanelVisibilityProvider></DataProvider>
  }

  await act(async () => { root.render(<Harness visible={true} />); await flushMicrotasks() })
  assert.equal(reads, 1)
  assert.equal(timers.delays.at(-1), 5_000, "visible tool-loading poll must keep main's 5000 ms cadence")
  assert.equal(timers.active.size, 1)

  await act(async () => { root.render(<Harness visible={false} />); await flushMicrotasks() })
  assert.equal(timers.active.size, 0, "hidden panel must cancel pending tool-loading poll timers")
  assert.equal(reads, 1)

  await act(async () => { root.render(<Harness visible={true} />); await flushMicrotasks() })
  assert.equal(timers.active.size, 1, "returning panel visible must reschedule tool-loading polling")
  await act(async () => { assert.equal(timers.fireNext(), true); await flushMicrotasks() })
  assert.equal(reads, 2)
  assert.equal(timers.delays.at(-1), 5_000)
})

test("row 2677: useUsageLimitResume keeps main 5s cadence while visible, stops when panel is hidden, and resumes when shown", async t => {
  const timers = captureTimers(t)
  const store = createDataStore({ principal: null, persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let reads = 0
  const service: KernelUsageLimitResume = {
    read: async () => { reads += 1; return "ask" },
    write: async (_id, choice) => choice,
  }
  const kernelId = "k1" as KernelId
  function Probe() { useUsageLimitResume(service, kernelId); return null }
  function Harness({ visible }: { readonly visible: boolean }) {
    return <DataProvider store={store}><PanelVisibilityProvider visible={visible}><Probe /></PanelVisibilityProvider></DataProvider>
  }

  await act(async () => { root.render(<Harness visible={true} />); await flushMicrotasks() })
  assert.equal(reads, 1)
  assert.equal(timers.delays.at(-1), 5_000, "visible usage-limit-resume poll must keep main's 5000 ms cadence")
  assert.equal(timers.active.size, 1)

  await act(async () => { root.render(<Harness visible={false} />); await flushMicrotasks() })
  assert.equal(timers.active.size, 0, "hidden panel must cancel pending usage-limit-resume poll timers")
  assert.equal(reads, 1)

  await act(async () => { root.render(<Harness visible={true} />); await flushMicrotasks() })
  assert.equal(timers.active.size, 1, "returning panel visible must reschedule usage-limit-resume polling")
  await act(async () => { assert.equal(timers.fireNext(), true); await flushMicrotasks() })
  assert.equal(reads, 2)
  assert.equal(timers.delays.at(-1), 5_000)
})
