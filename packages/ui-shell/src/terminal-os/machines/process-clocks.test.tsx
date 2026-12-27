// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { useProcessSamples } from "./use-process-samples.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("Machines opened again shows the kept clock at once and sets it anew, because it stood still while the device slept", async t => {
  const kernels = { order: ["k1"], byId: { k1: { id: "k1", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" } } } }
  let time = 1_000_000, hold = false
  const waiting: (() => void)[] = []
  const navigator = {
    kernels: { get: () => kernels, subscribe: () => () => {} }, watchKernelResource: () => () => {},
    requestKernel: async (_id: string, request: Record<string, unknown>) => {
      if (!("GetDaemonHealth" in request)) return { RunCommand: { kind: "exec_listed", execs: [] } }
      if (hold) await new Promise<void>(resolve => { waiting.push(resolve) })
      return { DaemonHealth: { projection: { metadata: { generated_at_ms: time } } } }
    },
  } as unknown as Navigator
  const outline = [{ id: "k1", connectivity: { state: "connected" }, projects: [] }] as unknown as readonly OutlineKernel[]
  let shown: number | null | undefined
  const Probe = ({ active }: { readonly active: boolean }) => { shown = useProcessSamples(navigator, outline, active).times.get("k1"); return null }
  const host = document.body.appendChild(document.createElement("div"))
  let root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const near = (wanted: number) => { assert.ok(typeof shown === "number" && Math.abs(shown - wanted) < 2_000, `${shown} is not ${wanted}`) }
  await act(async () => root.render(<Probe active />))
  near(1_000_000)
  await act(async () => root.unmount())
  // An hour passes for the machine while this device sleeps: its own counter does not move.
  time += 3_600_000; hold = true
  root = createRoot(host)
  await act(async () => root.render(<Probe active />))
  near(1_000_000)
  await act(async () => { for (const answer of waiting.splice(0)) answer() })
  near(4_600_000)
  // The same when the window only becomes visible again.
  await act(async () => root.render(<Probe active={false} />))
  time += 3_600_000; hold = false
  await act(async () => root.render(<Probe active />))
  near(8_200_000)
})

test("row 2685: idle Machines window stops 1 Hz re-renders once clocks sync and no timed rows exist", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  t.after(() => { if (prevHidden) Object.defineProperty(document, "hidden", prevHidden); else delete (document as { hidden?: boolean }).hidden })
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout"] })
  const kernels = { order: ["k1"], byId: { k1: { id: "k1", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" } } } }
  const navigator = {
    kernels: { get: () => kernels, subscribe: () => () => {} },
    watchKernelResource: () => () => {},
    requestKernel: async (_id: string, request: Record<string, unknown>) => {
      if ("GetDaemonHealth" in request) return { DaemonHealth: { projection: { metadata: { generated_at_ms: 1_000_000 } } } }
      return { RunCommand: { kind: "exec_listed", execs: [] } }
    },
  } as unknown as Navigator
  const outline = [{ id: "k1", connectivity: { state: "connected" }, projects: [] }] as unknown as readonly OutlineKernel[]
  let renders = 0
  const Probe = () => { renders += 1; useProcessSamples(navigator, outline, true); return null }
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => { root.render(<Probe />); await Promise.resolve(); await Promise.resolve() })
  const settledRenders = renders
  await act(async () => { t.mock.timers.tick(10_000); await Promise.resolve() })
  assert.equal(renders - settledRenders, 0, "synced idle Machines window with zero processes must not re-render every second")
})

test("row 2685: failing GetDaemonHealth backs off instead of retrying every second and recovers when healthy", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  t.after(() => { if (prevHidden) Object.defineProperty(document, "hidden", prevHidden); else delete (document as { hidden?: boolean }).hidden })
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout", "Date"] })
  const kernels = { order: ["k1"], byId: { k1: { id: "k1", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" } } } }
  let healthCalls = 0
  let failHealth = true
  const warn = console.warn
  console.warn = () => {}
  t.after(() => { console.warn = warn })

  const navigator = {
    kernels: { get: () => kernels, subscribe: () => () => {} },
    watchKernelResource: () => () => {},
    requestKernel: async (_id: string, request: Record<string, unknown>) => {
      if ("GetDaemonHealth" in request) {
        healthCalls += 1
        if (failHealth) throw new Error("temporarily unavailable")
        return { DaemonHealth: { projection: { metadata: { generated_at_ms: 2_000_000 } } } }
      }
      return { RunCommand: { kind: "exec_listed", execs: [] } }
    },
  } as unknown as Navigator
  const outline = [{ id: "k1", connectivity: { state: "connected" }, projects: [] }] as unknown as readonly OutlineKernel[]
  let shown: number | null | undefined
  const Probe = () => { shown = useProcessSamples(navigator, outline, true).times.get("k1"); return null }
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => { root.render(<Probe />); await Promise.resolve(); await Promise.resolve() })
  // Advance 10 seconds while GetDaemonHealth keeps failing: backoff must keep calls well below 10/10s.
  for (let i = 0; i < 10; i++) {
    await act(async () => { t.mock.timers.tick(1_000); await Promise.resolve(); await Promise.resolve() })
  }
  assert.equal(healthCalls <= 5, true, `failing GetDaemonHealth must back off instead of firing 1 Hz (got ${healthCalls} calls in 10s)`)

  // Once healthy, the next backed-off retry must synchronize the clock.
  failHealth = false
  for (let i = 0; i < 35; i++) {
    await act(async () => { t.mock.timers.tick(1_000); await Promise.resolve(); await Promise.resolve() })
    if (typeof shown === "number") break
  }
  assert.equal(typeof shown === "number", true, "backed-off retry must recover clock synchronization once GetDaemonHealth succeeds")
})
