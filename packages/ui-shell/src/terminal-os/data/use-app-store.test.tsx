// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { setPageScreenBlanked } from "../page-screen-blank.js"
import { DataProvider } from "./data-context.js"
import { useAppStore } from "./use-app-store.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function setVisibilityState(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { value: state, configurable: true })
  document.dispatchEvent(new window.Event("visibilitychange"))
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i++) await Promise.resolve()
}

test("row 2707: useAppStore followInstalls pauses progress polling while hidden or screen-blanked and catches up on wake", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  setVisibilityState("visible")
  setPageScreenBlanked(false)
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })

  let progressCalls = 0
  let step: "downloading" | "installed" = "downloading"
  const store = createDataStore({ principal: null, persistence: null })
  const navigator = {
    requestKernel: async (_kernelId: KernelId, request: { Store?: { action?: string } }) => {
      const action = request.Store?.action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://registry.example.test",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [],
            },
          },
        }
      }
      if (action === "progress") {
        progressCalls += 1
        return {
          Store: {
            result: {
              kind: "progress",
              installs: [{
                request_id: "req-2707",
                app_id: "com.chariox.todo",
                version: "1.0.0",
                step,
                received_bytes: step === "installed" ? 1000 : 250,
                total_bytes: 1000,
              }],
            },
          },
        }
      }
      return {}
    },
  } as unknown as Navigator

  const kernelId = "k1" as KernelId
  function Probe() {
    useAppStore(navigator, kernelId, null)
    return null
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
  })

  await act(async () => { root.render(<DataProvider store={store}><Probe /></DataProvider>) })
  await act(async () => { await flushMicrotasks() })
  assert.ok(progressCalls >= 1, "initial visible followInstalls read should run")

  // Hide the tab: advancing 10s must send zero Store progress RPCs.
  await act(async () => { setVisibilityState("hidden"); await flushMicrotasks() })
  const whileHiddenStart = progressCalls
  await act(async () => { t.mock.timers.tick(10_000); await flushMicrotasks() })
  assert.equal(progressCalls - whileHiddenStart, 0, "hidden tab must pause Store install progress polling")

  // Blank the phone screen while visibilityState is visible: advancing 10s must also send zero RPCs.
  await act(async () => {
    setPageScreenBlanked(true)
    setVisibilityState("visible")
    await flushMicrotasks()
  })
  const whileBlankedStart = progressCalls
  await act(async () => { t.mock.timers.tick(10_000); await flushMicrotasks() })
  assert.equal(progressCalls - whileBlankedStart, 0, "blanked screen must pause Store install progress polling")

  // Wake the screen with install finished: catches up immediately and stops polling once installed.
  step = "installed"
  await act(async () => {
    setPageScreenBlanked(false)
    t.mock.timers.tick(0)
    await flushMicrotasks()
  })
  assert.ok(progressCalls > whileBlankedStart, "unblanking must catch up Store install progress")
  const afterDone = progressCalls
  await act(async () => { t.mock.timers.tick(10_000); await flushMicrotasks() })
  assert.equal(progressCalls - afterDone, 0, "completed install must stop polling")
})
