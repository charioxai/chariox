// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { useProcessSamples } from "../data/use-process-samples.js"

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
