// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, finishedRoomWorkResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { setPageScreenBlanked } from "../page-screen-blank.js"
import { DataProvider } from "./data-context.js"
import { useKernelAddresses } from "./use-kernel-addresses.js"
import { useRoomTaskHistory, type TaskHistoryRoom } from "./use-room-task-history.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function setVisibilityState(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { value: state, configurable: true })
  document.dispatchEvent(new window.Event("visibilitychange"))
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i++) await Promise.resolve()
}

test("row 2703: useKernelAddresses pauses failed ListSessions retries while hidden or screen-blanked and retries on return", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  setVisibilityState("visible")
  setPageScreenBlanked(false)
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })

  let calls = 0
  let shouldFail = true
  const store = createDataStore({ principal: null, persistence: null })
  const navigator = {
    requestKernel: async () => {
      calls += 1
      if (shouldFail) throw new Error("machine unreachable")
      return { SessionsListed: { sessions: [] } }
    },
    roomNotice: { update: () => {} },
  } as unknown as Navigator

  const kernelId = "k1" as KernelId
  function Probe() {
    useKernelAddresses(navigator, kernelId)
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
  assert.equal(calls, 1, "initial visible load runs once")

  // Hide tab: advancing 60s must send zero retry RPCs.
  await act(async () => { setVisibilityState("hidden"); await flushMicrotasks() })
  const whileHiddenStart = calls
  await act(async () => { t.mock.timers.tick(60_000); await flushMicrotasks() })
  assert.equal(calls - whileHiddenStart, 0, "hidden tab must pause useKernelAddresses retries")

  // Blank phone screen while visibilityState is visible: advancing 60s must also send zero retry RPCs.
  await act(async () => {
    setPageScreenBlanked(true)
    setVisibilityState("visible")
    await flushMicrotasks()
  })
  const whileBlankedStart = calls
  await act(async () => { t.mock.timers.tick(60_000); await flushMicrotasks() })
  assert.equal(calls - whileBlankedStart, 0, "blanked screen must pause useKernelAddresses retries")

  // Wake screen and allow recovery: retries promptly and stops once successful.
  shouldFail = false
  await act(async () => {
    setPageScreenBlanked(false)
    t.mock.timers.tick(2_000)
    await flushMicrotasks()
  })
  assert.ok(calls > whileBlankedStart, "unblanking must retry failed ListSessions read")
  const afterSuccess = calls
  await act(async () => { t.mock.timers.tick(60_000); await flushMicrotasks() })
  assert.equal(calls - afterSuccess, 0, "successful read must stop retrying")
})

test("row 2703: useRoomTaskHistory pauses failed background refresh retries while hidden or screen-blanked and retries on return", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  setVisibilityState("visible")
  setPageScreenBlanked(false)
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })

  const kernelId = "k1" as KernelId
  const roomId = "room-1"
  const store = createDataStore({ principal: null, persistence: null })
  store.put(finishedRoomWorkResource, kernelId, { roomId }, [{
    work_id: "w-1",
    agent_id: "a1",
    state: "completed",
    reason: "done",
    last_progress_at_ms: 2000,
  }])

  let calls = 0
  let shouldFail = true
  const navigator = {
    requestKernel: async () => {
      calls += 1
      if (shouldFail) throw new Error("machine unreachable")
      return { FinishedRoomWork: { work: [], next_before: null } }
    },
  } as unknown as Navigator

  const room: TaskHistoryRoom = {
    kernelId,
    roomId,
    knownSessionState: () => null,
    state: { subscribe: () => () => {} },
  }

  function Probe() {
    useRoomTaskHistory(navigator, room)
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
  assert.equal(calls, 1, "initial visible refresh runs once")

  // Hide tab: advancing 60s must send zero retry RPCs.
  await act(async () => { setVisibilityState("hidden"); await flushMicrotasks() })
  const whileHiddenStart = calls
  await act(async () => { t.mock.timers.tick(60_000); await flushMicrotasks() })
  assert.equal(calls - whileHiddenStart, 0, "hidden tab must pause useRoomTaskHistory retries")

  // Blank screen while visible: advancing 60s must also send zero retry RPCs.
  await act(async () => {
    setPageScreenBlanked(true)
    setVisibilityState("visible")
    await flushMicrotasks()
  })
  const whileBlankedStart = calls
  await act(async () => { t.mock.timers.tick(60_000); await flushMicrotasks() })
  assert.equal(calls - whileBlankedStart, 0, "blanked screen must pause useRoomTaskHistory retries")

  // Wake screen and allow recovery: retries promptly and stops once successful.
  shouldFail = false
  await act(async () => {
    setPageScreenBlanked(false)
    t.mock.timers.tick(2_000)
    await flushMicrotasks()
  })
  assert.ok(calls > whileBlankedStart, "unblanking must retry failed ListFinishedRoomWork read")
  const afterSuccess = calls
  await act(async () => { t.mock.timers.tick(60_000); await flushMicrotasks() })
  assert.equal(calls - afterSuccess, 0, "successful read must stop retrying")
})
