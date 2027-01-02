// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelEntry, type KernelRequest } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { fakeElementTiming } from "./fake-element-timing.js"
import { glassMarks, reportGlassIn } from "./glass-mark.js"
import DeviceLockScreen from "./lock-screen.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const dialogs = document.defaultView!.HTMLDialogElement.prototype
dialogs.showModal = function () { this.open = true }
dialogs.close = function () { this.open = false }

const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

const lockedStatus = {
  op: "lock",
  lock: {
    pin_configured: true,
    locked: true,
    chariox_locked: true,
    shell_locked: false,
    screen_blanked: false,
    auto_lock_secs: 300,
    failed_attempts: 0,
    enforced_for_client: true,
    do_not_disturb: false,
  },
}

const incomingCallInteraction = (callId = "c-lock-1") => ({
  id: `call-ring-${callId}`,
  card_type: "incoming_call",
  surface: "card",
  kind: "choice",
  level: "info",
  call: { number: "+491705550101", contact_name: "Anna", machine_id: "oneplus", machine_name: "mobian" },
  title: "Anna",
  message: "Incoming call",
  requested_at_ms: Date.UTC(2026, 11, 22, 19, 0),
  choices: [
    { id: "answer", label: "Answer", style: "primary" },
    { id: "agent_answers", label: "Agent answers", style: "secondary" },
    { id: "decline", label: "Decline", style: "danger" },
  ],
})

test("row 1554: lock screen under an incoming call does not blank the status bar after 6 seconds, and resumes blanking after the call ends", async t => {
  const phoneKernel = new FakeKernel(id("phone-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Personal phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
  ]
  phoneKernel.kernelAccessInteractions = [incomingCallInteraction("c-strip-1")]
  const send = phoneKernel.send.bind(phoneKernel)
  phoneKernel.send = (async (request: KernelRequest) => {
    if ("Device" in request) {
      const cmd = (request.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock" && cmd.action === "status") {
        return { Device: { result: lockedStatus } } as never
      }
    }
    return send(request)
  }) as typeof phoneKernel.send

  const shell = await mount(t, {
    kernels: [phoneKernel],
    entries,
    compact: true,
    localKernelId: id("phone-1"),
    url: "https://app.test/terminal?kiosk=1&top_inset=40&machine=phone-1",
  })
  await act(async () => { phoneKernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle(60)

  const host = shell.doc.querySelector<HTMLElement>(".terminal-os")!
  assert.ok(shell.doc.querySelector("[data-device-lock-screen]"), "lock screen is mounted underneath")
  assert.ok(shell.doc.querySelector("[data-incoming-call-fullscreen='call-ring-c-strip-1']"), "incoming call screen is over lock")

  // Wait past LOCK_IDLE_BLANK_MS (6000 ms) so the lock screen's idle timer would have fired.
  await settle(6_200)
  assert.equal(host.getAttribute("data-lock-blanked"), null, "lock screen must not blank host while a call is over it")
  const statusBar = shell.doc.querySelector<HTMLElement>(".phone-status-bar")
  if (statusBar) {
    assert.notEqual(statusBar.getAttribute("data-screen-blanked"), "true", "status bar must not turn into a black strip over the call")
  }
})

test("row 1554: DeviceLockScreen clears blanking immediately when callActive turns true and resumes blanking when callActive turns false", async t => {
  const container = document.createElement("div")
  container.className = "terminal-os"
  document.body.appendChild(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  const nav = {
    requestKernel: async () => ({ Device: { result: lockedStatus } }),
    watchKernelResource: () => () => {},
    watchKernelFeed: () => () => {},
  } as never
  const store = createDataStore(nav)

  const renderLock = (callActive: boolean) => act(async () => {
    root.render(
      <DataProvider store={store}>
        <DeviceLockScreen
          navigator={nav}
          kernelId={id("phone-1")}
          machineName="Personal phone"
          initialState={lockedStatus.lock}
          idleBlankMs={40}
          callActive={callActive}
        />
      </DataProvider>,
    )
  })

  // 1. Without a call, lock screen blanks after idleBlankMs.
  await renderLock(false)
  await settle(80)
  assert.equal(container.getAttribute("data-lock-blanked"), "true", "idle lock screen blanks normally with no call")

  // 2. When an incoming call arrives (callActive=true), blanking clears immediately and stays clear past idleBlankMs.
  await renderLock(true)
  assert.equal(container.getAttribute("data-lock-blanked"), null, "incoming call immediately unblanks the lock screen")
  await settle(80)
  assert.equal(container.getAttribute("data-lock-blanked"), null, "lock screen stays unblanked while call is active")

  // 3. When the call ends (callActive=false), idle blanking resumes cleanly.
  await renderLock(false)
  assert.equal(container.getAttribute("data-lock-blanked"), null, "fresh idle window after call ends")
  await settle(80)
  assert.equal(container.getAttribute("data-lock-blanked"), "true", "idle blanking resumes after call ends")
})

test("lock screen swipe-to-unlock works cross-realm when globalThis.Element is undefined", async t => {
  const container = document.createElement("div")
  container.className = "terminal-os"
  document.body.appendChild(container)
  const root = createRoot(container)
  const hadGlobalElement = "Element" in globalThis
  const previousGlobalElement = (globalThis as { Element?: unknown }).Element
  t.after(async () => {
    if (hadGlobalElement) (globalThis as { Element?: unknown }).Element = previousGlobalElement
    else delete (globalThis as { Element?: unknown }).Element
    await act(async () => root.unmount())
    container.remove()
  })

  const nav = {
    requestKernel: async () => ({ Device: { result: lockedStatus } }),
    watchKernelResource: () => () => {},
    watchKernelFeed: () => () => {},
  } as never
  const store = createDataStore(nav)

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <DeviceLockScreen
          navigator={nav}
          kernelId={id("phone-1")}
          machineName="Personal phone"
          initialState={lockedStatus.lock}
          idleBlankMs={60_000}
        />
      </DataProvider>,
    )
  })

  delete (globalThis as { Element?: unknown }).Element
  const screen = container.querySelector<HTMLElement>("[data-device-lock-screen]")!
  const cover = container.querySelector<HTMLElement>("[data-lock-cover]")!
  assert.equal(screen.getAttribute("data-lock-stage"), "cover")

  const pointer = (type: string, x: number, y: number) => {
    const event = new document.defaultView!.Event(type, { bubbles: true, cancelable: true })
    Object.assign(event, { pointerId: 1, pointerType: "mouse", isPrimary: true, clientX: x, clientY: y })
    return event
  }
  const touch = (type: string, x: number, y: number) => {
    const event = new document.defaultView!.Event(type, { bubbles: true, cancelable: true })
    const point = { identifier: 1, clientX: x, clientY: y }
    Object.assign(event, {
      touches: type === "touchstart" ? [point] : [],
      changedTouches: [point],
    })
    return event
  }

  // Swiping starting on a lock-talk stop control is still blocked cross-realm (both touch and pointer).
  const stopButton = document.createElement("button")
  stopButton.setAttribute("data-action", "lock-talk-stop")
  cover.appendChild(stopButton)
  await act(async () => {
    stopButton.dispatchEvent(touch("touchstart", 195, 640))
    stopButton.dispatchEvent(touch("touchend", 195, 520))
    stopButton.dispatchEvent(pointer("pointerdown", 195, 640))
    stopButton.dispatchEvent(pointer("pointerup", 195, 520))
  })
  assert.equal(screen.getAttribute("data-lock-stage"), "cover", "swipe on lock-talk-stop must remain blocked cross-realm")
  stopButton.remove()

  // A normal upward touch swipe on the cover unlocks to the PIN stage without throwing ReferenceError: Element is not defined.
  await act(async () => {
    cover.dispatchEvent(touch("touchstart", 195, 640))
    cover.dispatchEvent(touch("touchend", 195, 520))
  })
  assert.equal(screen.getAttribute("data-lock-stage"), "pin", "upward touch swipe opens PIN stage even when globalThis.Element is undefined")
})

test("row 2382: the page says that its lock screen is lit only while the browser shows more than black", async t => {
  document.title = "Chariox"
  const container = document.createElement("div")
  container.className = "terminal-os"
  document.body.appendChild(container)
  const root = createRoot(container)
  const { paint } = fakeElementTiming(t, window)
  const stop = reportGlassIn(document)
  t.after(async () => { await act(async () => root.unmount()); container.remove(); stop() })
  const nav = {
    requestKernel: async () => ({ Device: { result: lockedStatus } }),
    watchKernelResource: () => () => {},
    watchKernelFeed: () => () => {},
  } as never
  const store = createDataStore(nav)
  const show = (callActive: boolean) => act(async () => {
    root.render(
      <DataProvider store={store}>
        <DeviceLockScreen navigator={nav} kernelId={id("phone-1")} machineName="Personal phone" initialState={lockedStatus.lock} idleBlankMs={40} callActive={callActive} />
      </DataProvider>,
    )
  })
  const says = () => [document.title.includes(glassMarks.lock), document.title.includes(glassMarks.lit)]

  await show(false)
  paint()
  assert.deepEqual(says(), [true, true])
  await settle(80)
  assert.deepEqual(says(), [true, false], "black, and nothing of the unlocked screen is left")
  await show(true)
  assert.deepEqual(says(), [true, false], "the browser has not shown it yet")
  paint()
  assert.deepEqual(says(), [true, true])
})
