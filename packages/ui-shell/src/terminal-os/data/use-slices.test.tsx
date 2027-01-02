// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "./data-context.js"
import { setPageScreenBlanked } from "../page-screen-blank.js"
import { useSlices } from "./use-slices.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function setVisibilityState(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { value: state, configurable: true })
  document.dispatchEvent(new window.Event("visibilitychange"))
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i++) await Promise.resolve()
}

test("row 2690: useSlices transition polling pauses while hidden or screen-blanked and catches up on return", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  setVisibilityState("visible")
  setPageScreenBlanked(false)
  t.after(() => {
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
  })
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })

  let calls = 0
  const store = createDataStore({ principal: null, persistence: null })
  const navigator = {
    requestKernel: async () => {
      calls += 1
      return {
        SlicesListed: {
          slices: [{ id: "s1", name: "dev", status: "starting", provider_auth: [] }],
          starts: [],
        },
      }
    },
  } as unknown as Navigator

  const kernelId = "k1" as KernelId
  function Probe() { useSlices(navigator, kernelId, true); return null }
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(<DataProvider store={store}><Probe /></DataProvider>)
    await flushMicrotasks()
  })

  // Hide the tab: advancing 30s must send zero ListSlices calls.
  await act(async () => { setVisibilityState("hidden"); await flushMicrotasks() })
  const whileHiddenStart = calls
  await act(async () => { t.mock.timers.tick(30_000); await flushMicrotasks() })
  assert.equal(calls - whileHiddenStart, 0, "hidden tab must pause slice transition polling")

  // Return visible: catches up promptly.
  await act(async () => { setVisibilityState("visible"); t.mock.timers.tick(0); await flushMicrotasks() })
  assert.equal(calls > whileHiddenStart, true, "returning visible must catch up slice transition state")

  // Blank phone screen: advancing 30s must send zero ListSlices calls.
  await act(async () => { setPageScreenBlanked(true); await flushMicrotasks() })
  const whileBlankedStart = calls
  await act(async () => { t.mock.timers.tick(30_000); await flushMicrotasks() })
  assert.equal(calls - whileBlankedStart, 0, "blanked phone screen must pause slice transition polling")

  // Unblank phone screen: catches up promptly.
  await act(async () => { setPageScreenBlanked(false); t.mock.timers.tick(0); await flushMicrotasks() })
  assert.equal(calls > whileBlankedStart, true, "unblanking screen must resume slice transition polling")
})

test("row 2690: useSlices transition polling backs off on repeated read failures instead of fixed 5s polling", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  setVisibilityState("visible")
  setPageScreenBlanked(false)
  t.after(() => {
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
  })
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })

  let calls = 0
  let fail = false
  const store = createDataStore({ principal: null, persistence: null })
  const navigator = {
    requestKernel: async () => {
      calls += 1
      if (fail) throw new Error("machine unreachable")
      return {
        SlicesListed: {
          slices: [{ id: "s1", name: "dev", status: "starting", provider_auth: [] }],
          starts: [],
        },
      }
    },
  } as unknown as Navigator

  const kernelId = "k1" as KernelId
  function Probe() { useSlices(navigator, kernelId, true); return null }
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(<DataProvider store={store}><Probe /></DataProvider>)
    await flushMicrotasks()
  })

  fail = true
  const startCalls = calls
  // Advance 60 seconds in 5s steps: fixed 5s polling fires ~12 calls; backoff must stay well below 8.
  for (let i = 0; i < 12; i++) {
    await act(async () => { t.mock.timers.tick(5_000); await flushMicrotasks() })
  }
  const failedCalls = calls - startCalls
  assert.equal(failedCalls <= 7, true, `failed slice transition reads must back off instead of polling every 5s (got ${failedCalls} calls in 60s)`)
})
