// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  phoneStatusResource,
  type CallSnapshot,
  type KernelId,
  type KernelPhoneClient,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { DataProvider } from "../../data/data-context.js"
import { setPageScreenBlanked } from "../../page-screen-blank.js"
import { SelectedMachineContext } from "../../selected-machine.js"
import { IncomingCallSurface } from "./incoming-call-surface.js"
import { PhoneWindow } from "./phone-window.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
await decodeWindowResources()

const dialogs = document.defaultView!.HTMLDialogElement.prototype
dialogs.showModal = function () { this.open = true }
dialogs.close = function () { this.open = false }

const phoneKernel = {
  id: "phone-1" as KernelId,
  name: "Personal phone",
  machineName: "oneplus6",
  connectivity: { state: "connected", protocol: 1066 },
  projects: [],
} as unknown as OutlineKernel

const activeCall: CallSnapshot = {
  call_id: "call-2697",
  direction: "inbound",
  number: "+12025550123",
  contact_name: "Ada Example",
  state: "active",
  handler: { kind: "person" },
  voice_mode: "none",
  muted: false,
  speaker: false,
  started_at_ms: 1_000,
  answered_at_ms: 10_000,
  missed: false,
}

test("row 2697: PhoneWindow pauses its 1 Hz call clock while screen is blanked and resumes on wake", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  setPageScreenBlanked(false)
  t.mock.timers.enable({ apis: ["setInterval"] })

  let clock = 20_000
  let ticks = 0
  const now = () => {
    ticks += 1
    return clock
  }

  const store = createDataStore({ principal: "person", persistence: null })
  store.put(phoneStatusResource, phoneKernel.id, undefined, {
    voice_capable: true,
    open_calls: [activeCall],
    missed_count: 0,
  })

  const client = {
    kernelId: phoneKernel.id,
    onEvent: () => () => {},
    status: async () => ({ voice_capable: true, open_calls: [activeCall], missed_count: 0 }),
    history: async () => [],
    readCall: async () => ({ kind: "call", detail: { call: activeCall, lines: [], next_seq: 0 } }),
  } as unknown as KernelPhoneClient

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    setPageScreenBlanked(false)
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: phoneKernel, handset: phoneKernel.id, select: () => {} }}>
          <PhoneWindow client={client} initial={phoneKernel.id} kernels={[phoneKernel]} now={now} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  // Visible active call ticks at 1 Hz.
  const beforeVisible = ticks
  clock = 22_000
  await act(async () => { t.mock.timers.tick(2_000) })
  assert.ok(ticks > beforeVisible, "visible active call should tick at 1 Hz")
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "0:12")

  // Proximity screen blanking while document.hidden stays false must pause the 1 Hz timer.
  await act(async () => { setPageScreenBlanked(true) })
  const whileBlankedStart = ticks
  clock = 27_000
  await act(async () => { t.mock.timers.tick(5_000) })
  assert.equal(ticks - whileBlankedStart, 0, "blanked screen must pause PhoneWindow 1 Hz call timer")

  // Waking the screen refreshes elapsed time immediately and resumes 1 Hz ticking.
  await act(async () => { setPageScreenBlanked(false) })
  assert.ok(ticks > whileBlankedStart, "unblanking must refresh PhoneWindow call clock immediately")
  assert.equal(host.querySelector("[data-call-status-line]")?.textContent, "0:17")
  const afterWake = ticks
  clock = 28_000
  await act(async () => { t.mock.timers.tick(1_000) })
  assert.ok(ticks > afterWake, "unblanking must resume PhoneWindow 1 Hz ticking")
})

test("row 2697: IncomingCallSurface pauses its 1 Hz call clock while screen is blanked and resumes on wake", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  setPageScreenBlanked(false)
  t.mock.timers.enable({ apis: ["setInterval"] })

  let clock = 20_000
  let ticks = 0
  const now = () => {
    ticks += 1
    return clock
  }

  const agentCall: CallSnapshot = {
    ...activeCall,
    call_id: "call-agent-2697",
    handler: { kind: "agent", instruction: "Take message" },
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    setPageScreenBlanked(false)
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })

  await act(async () => {
    root.render(
      <IncomingCallSurface
        entries={[]}
        agentCalls={[{ key: "phone-1:call-agent-2697", kernel: phoneKernel, call: agentCall, agentName: "Call assistant" }]}
        device="phone"
        compact={true}
        localKernelId={phoneKernel.id}
        pendingKeys={new Set()}
        onAnswer={() => {}}
        now={now}
      />,
    )
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  // Visible active call ticks at 1 Hz.
  const beforeVisible = ticks
  clock = 22_000
  await act(async () => { t.mock.timers.tick(2_000) })
  assert.ok(ticks > beforeVisible, "visible IncomingCallSurface active call should tick at 1 Hz")

  // Proximity screen blanking while document.hidden stays false must pause the 1 Hz timer.
  await act(async () => { setPageScreenBlanked(true) })
  const whileBlankedStart = ticks
  clock = 27_000
  await act(async () => { t.mock.timers.tick(5_000) })
  assert.equal(ticks - whileBlankedStart, 0, "blanked screen must pause IncomingCallSurface 1 Hz call timer")

  // Waking the screen refreshes elapsed time immediately and resumes 1 Hz ticking.
  await act(async () => { setPageScreenBlanked(false) })
  assert.ok(ticks > whileBlankedStart, "unblanking must refresh IncomingCallSurface call clock immediately")
  const afterWake = ticks
  clock = 28_000
  await act(async () => { t.mock.timers.tick(1_000) })
  assert.ok(ticks > afterWake, "unblanking must resume IncomingCallSurface 1 Hz ticking")
})
