// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, deviceLockResource, type DeviceLockState, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import type { KernelMessagesClient } from "@chariox/terminal-domain/messages"
import { DataProvider } from "../../data/data-context.js"
import { useAppVisibility } from "../../data/use-messages-unread.js"
import { MachineServicesContext } from "../../data/use-machine-services.js"
import { SelectedMachineContext } from "../../selected-machine.js"
import { MessagesWindow } from "./messages-window.js"

function setupDom() {
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", {
    url: "https://chariox.test/",
  })
  const prev = {
    IS_REACT_ACT_ENVIRONMENT: (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT,
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    Event: globalThis.Event,
    CustomEvent: globalThis.CustomEvent,
  }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Event: dom.window.Event,
    CustomEvent: dom.window.CustomEvent,
  })
  const rootEl = dom.window.document.getElementById("root")!
  const root = createRoot(rootEl)
  return {
    dom,
    rootEl,
    root,
    cleanup() {
      act(() => root.unmount())
      Object.assign(globalThis, prev)
      dom.window.close()
    },
  }
}

const phoneKernel = {
  id: "phone-1" as KernelId,
  name: "OnePlus 6",
  shared: false,
  availability: { listed: true },
  connectivity: { state: "connected" },
  projects: [{
    id: "p1",
    name: "Default",
    rooms: [{
      room: { id: "room-1", title: "Home", agents: [{ id: "agent-1", name: "Assistant" }] },
    }],
  }],
} as unknown as OutlineKernel

test("Messages and Phone follow the selected machine's advertised services while Contacts stays universal", async () => {
  const { root, rootEl, cleanup } = setupDom()
  function Tiles() {
    const visible = useAppVisibility()
    return <>{["messages", "phone", "contacts"].filter(id => visible({ id })).join(",")}</>
  }
  const serverKernel: OutlineKernel = { ...phoneKernel, id: "server-kernel" as KernelId, name: "20A7" }
  const services = new Map([
    [serverKernel.id, { phone: false, messages: false }],
    [phoneKernel.id, { phone: true, messages: true }],
  ])
  try {
    for (const [kernel, expected] of [
      [serverKernel, "contacts"],
      [phoneKernel, "messages,phone,contacts"],
      [serverKernel, "contacts"],
    ] as const) {
      await act(async () => {
        root.render(
          <SelectedMachineContext.Provider value={{ kernel, select: () => {} }}>
            <MachineServicesContext.Provider value={services}>
              <Tiles />
            </MachineServicesContext.Provider>
          </SelectedMachineContext.Provider>,
        )
      })
      assert.equal(rootEl.textContent, expected)
    }
  } finally {
    cleanup()
  }
})

const thread = { thread_id: "thread-1", peer: "+15550000100", contact_name: "Alex", can_reply: true, last_message_preview: "On my way", last_message_at_ms: 1_700_000_001_000, unread_count: 0, last_message_direction: "inbound" }
const smsStatus = { sms_capable: true, modem_name: "Modem", unread_count: 0, threads_revision: 1, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [], default_agent: null } }
const lockedRefusal = () => Object.assign(new Error("This device is locked. Enter your PIN to unlock."), { code: "device_locked" })
const lockState = (locked: boolean, pin = true): DeviceLockState => ({ pin_configured: pin, locked, chariox_locked: locked, shell_locked: locked, screen_blanked: false, failed_attempts: 0, enforced_for_client: true })

interface LockedPhone {
  readonly lock: (locked: boolean, pin?: boolean) => Promise<void>
  /** Sends a text that the machine refuses with `failure`; returns the message shown for it. */
  readonly send: (failure: Error) => Promise<string | null>
  readonly text: () => string
  readonly alert: () => string | null
  readonly asked: string[]
  /** Answers held back while `hold` is on. */
  readonly held: Array<() => void>
  readonly hold: (on: boolean) => void
}

/** A Messages window opened behind the lock screen: the machine refuses every read until the unlock. */
async function lockedMessages(run: (phone: LockedPhone) => Promise<void>, holdAnswers = false) {
  const { root, rootEl, cleanup } = setupDom()
  const store = createDataStore({ principal: "person-1", persistence: null })
  let refuses = true, holding = holdAnswers, sendFailure: Error = lockedRefusal()
  const asked: string[] = [], held: Array<() => void> = []
  const answer = <T,>(name: string, value: T) => async (): Promise<T> => {
    asked.push(name)
    const refused = refuses
    if (holding) await new Promise<void>(resolve => { held.push(resolve) })
    if (refused) throw lockedRefusal()
    return value
  }
  const client = {
    kernelId: phoneKernel.id,
    status: answer("status", smsStatus),
    listThreads: answer("threads", { threads: [thread], unread_count: 0 }),
    getThread: answer("thread", { thread, messages: [{ seq: 1, message_id: "sms-1", thread_id: "thread-1", peer: "+15550000100", direction: "inbound", state: "received", body: "See you at six", timestamp_ms: 1_700_000_001_000, read_at_ms: 1, sent_by: "peer" }] }),
    listContacts: answer("contacts", []),
    send: async () => { throw sendFailure },
  } as unknown as KernelMessagesClient
  const lock = (locked: boolean, pin = true) => act(async () => {
    refuses = locked
    store.put(deviceLockResource, phoneKernel.id, undefined, lockState(locked, pin))
  })
  try {
    store.put(deviceLockResource, phoneKernel.id, undefined, lockState(true))
    await act(async () => { root.render(<DataProvider store={store}><MessagesWindow client={client} initial={phoneKernel.id} initialThreadId="thread-1" kernels={[phoneKernel]} /></DataProvider>) })
    const alert = () => rootEl.querySelector("[data-messages-error] span")?.textContent ?? null
    const send = async (failure: Error) => {
      sendFailure = failure
      const input = rootEl.querySelector<HTMLInputElement>("[data-messages-reply-input]")!, view = rootEl.ownerDocument.defaultView!
      await act(async () => {
        Object.getOwnPropertyDescriptor(view.HTMLInputElement.prototype, "value")!.set!.call(input, "On my way")
        input.dispatchEvent(new view.Event("input", { bubbles: true }))
      })
      await act(async () => { rootEl.querySelector<HTMLButtonElement>("[data-action='messages-reply-send']")!.click() })
      return alert()
    }
    await run({ lock, send, text: () => rootEl.textContent ?? "", alert, asked, held, hold: on => { holding = on } })
  } finally {
    cleanup()
  }
}

for (const pin of [true, false]) test(`Messages opened behind the lock screen loads after the unlock ${pin ? "with" : "without"} a PIN and keeps no lock message`, () => lockedMessages(async phone => {
  await phone.lock(true, pin)
  assert.equal(phone.alert(), null)
  assert.doesNotMatch(phone.text(), /locked|PIN/)
  phone.asked.length = 0
  await phone.lock(false, pin)
  assert.equal(phone.alert(), null)
  assert.match(phone.text(), /Alex/)
  assert.match(phone.text(), /See you at six/)
  assert.deepEqual([...new Set(phone.asked)].sort(), ["contacts", "status", "thread", "threads"])
  // Nothing was refused since: another lock and unlock asks for nothing.
  phone.asked.length = 0
  await phone.lock(true, pin)
  await phone.lock(false, pin)
  assert.deepEqual(phone.asked, [])
}))

test("a refusal that arrives only after the unlock is asked again, once", () => lockedMessages(async phone => {
  await phone.lock(false)
  assert.equal(phone.asked.length, 3)
  phone.hold(false)
  await act(async () => { for (const release of phone.held.splice(0)) release() })
  assert.equal(phone.alert(), null)
  assert.match(phone.text(), /Alex/)
  assert.match(phone.text(), /See you at six/)
  assert.equal(phone.asked.filter(name => name === "status").length, 2)
}, true))

test("a text the lock refused says that it was not sent, and a failure of the modem keeps its own words", () => lockedMessages(async phone => {
  await phone.lock(false)
  assert.equal(await phone.send(lockedRefusal()), "The message was not sent because the screen was locked. Send it again.")
  assert.equal(await phone.send(new Error("The modem did not answer.")), "The modem did not answer.")
}))
