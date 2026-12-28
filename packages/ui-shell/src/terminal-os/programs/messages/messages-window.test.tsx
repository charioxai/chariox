// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, deviceLockResource, type DeviceLockState, type KernelId, type OutlineKernel, type SmsMessageRecord, type SmsThreadSummary } from "@chariox/terminal-domain"
import { contactsMinimumProtocolVersion, type KernelContactsClient } from "@chariox/terminal-domain/contacts"
import { messagesThreadDetailResource, type KernelMessagesClient } from "@chariox/terminal-domain/messages"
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

/** The phone in a version that keeps the person's contacts. */
const currentPhone = { ...phoneKernel, connectivity: { state: "connected", protocol: contactsMinimumProtocolVersion } } as unknown as OutlineKernel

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
    send: async () => { throw sendFailure },
  } as unknown as KernelMessagesClient
  const contactsClient = { kernelId: phoneKernel.id, list: answer("contacts", { contacts: [], total: 0 }) } as unknown as KernelContactsClient
  const lock = (locked: boolean, pin = true) => act(async () => {
    refuses = locked
    store.put(deviceLockResource, phoneKernel.id, undefined, lockState(locked, pin))
  })
  try {
    store.put(deviceLockResource, phoneKernel.id, undefined, lockState(true))
    await act(async () => { root.render(<DataProvider store={store}><MessagesWindow client={client} contactsClient={contactsClient} initial={phoneKernel.id} initialThreadId="thread-1" kernels={[currentPhone]} /></DataProvider>) })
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

// Row 1983: one text can go, not only the whole conversation. Page nodes are compared inside `ok`: a failed `equal` prints the whole page.
async function openConversation(bodies: readonly string[]) {
  const { MessagesWindow } = await import("./messages-window.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const { createKernelMessagesClient } = await import("@chariox/terminal-domain/messages")
  const { DataProvider } = await import("../../data/data-context.js")
  const page = setupDom()
  // How the machine's refusal reaches the page for a conversation that is gone.
  const gone = createKernelMessagesClient(phoneKernel.id, {
    send: async () => {
      throw Object.assign(new Error("kernel transport `messages` failed: relay transport `messages` failed with code `messages_thread_not_found` (retryable=false): That message thread was not found."), { code: "local_transport_error" })
    },
  })
  let kept: SmsMessageRecord[] = bodies.map((body, index) => ({
    seq: index + 1, message_id: `m${index + 1}`, thread_id: "t1", peer: "+15550000101", direction: "inbound", state: "received",
    body, timestamp_ms: 1_700_000_000_000 + index, read_at_ms: 1_700_000_000_000 + index, sent_by: "peer",
  }))
  const thread = () => ({
    thread_id: "t1", peer: "+15550000101", contact_name: "Mira", can_reply: true, last_message_preview: kept.at(-1)?.body ?? "",
    last_message_at_ms: 1_700_000_000_000, unread_count: 0, last_message_direction: "inbound" as const,
  })
  const deleted: string[] = []
  const rules = { default_rule: { mode: "off", instruction: "" }, contact_rules: [], default_agent: null }
  const client = {
    kernelId: phoneKernel.id,
    status: async () => ({ sms_capable: true, unread_count: 0, threads_revision: 1, rules }),
    listThreads: async () => ({ threads: kept.length ? [thread()] : [], unread_count: 0 }),
    getThread: async () => {
      if (!kept.length) return gone.getThread("t1")
      return { thread: thread(), messages: kept }
    },
    deleteMessage: async (id: string) => {
      deleted.push(id)
      kept = kept.filter(message => message.message_id !== id)
      return { id, unread_count: 0 }
    },
  } as unknown as KernelMessagesClient
  const store = createDataStore({ principal: "person-1", persistence: null })
  await act(async () => {
    page.root.render(
      <DataProvider store={store}>
        <MessagesWindow client={client} initial={phoneKernel.id} initialThreadId="t1" kernels={[phoneKernel]} />
      </DataProvider>,
    )
  })
  const doc = page.dom.window.document
  const bubble = (words: string) => [...doc.querySelectorAll<HTMLElement>(".messages-bubble")].find(node => node.textContent === words)!
  const pointer = (target: HTMLElement, type: string, y: number) => act(async () => {
    const event = new page.dom.window.MouseEvent(type, { bubbles: true, cancelable: true, clientX: 40, clientY: y })
    Object.assign(event, { pointerType: "touch", pointerId: 1 })
    target.dispatchEvent(event)
  })
  // True when the browser may still turn the lifted finger into a click.
  const lift = async (target: HTMLElement, y: number) => {
    await pointer(target, "pointerup", y)
    let clicks = true
    await act(async () => { clicks = target.dispatchEvent(new page.dom.window.Event("touchend", { bubbles: true, cancelable: true })) })
    return clicks
  }
  const wait = (ms: number) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
  const click = (action: string) => act(async () => {
    const button = doc.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)
    assert.ok(button, `${action} is on the page`)
    button.click()
  })
  return { ...page, doc, deleted, bubble, pointer, lift, wait, click, bodies: () => [...doc.querySelectorAll(".messages-bubble")].map(node => node.textContent) }
}

test("row 1983: a long press on one text deletes that text alone, after a question", async () => {
  const page = await openConversation(["Birnbaum am Zaun", "Kirschkern im Schuh"])
  try {
    // A finger that moves is scrolling.
    await page.pointer(page.bubble("Birnbaum am Zaun"), "pointerdown", 100)
    await page.pointer(page.bubble("Birnbaum am Zaun"), "pointermove", 140)
    await page.wait(500)
    assert.ok(!page.doc.querySelector('[role="menu"]'))
    assert.equal(await page.lift(page.bubble("Birnbaum am Zaun"), 140), true)

    await page.pointer(page.bubble("Birnbaum am Zaun"), "pointerdown", 100)
    await page.wait(500)
    assert.equal(await page.lift(page.bubble("Birnbaum am Zaun"), 100), false, "a click would close the sheet the press opened")
    assert.ok(page.doc.querySelector('[role="menu"][aria-label="Message actions"]'))
    await page.click("messages-delete-message")
    assert.match(page.doc.querySelector('[role="dialog"]')?.textContent ?? "", /Delete this message\? This can’t be undone\./)
    await page.click("messages-cancel-delete-message")
    assert.deepEqual(page.deleted, [], "Cancel deletes nothing")

    await act(async () => { page.bubble("Birnbaum am Zaun").dispatchEvent(new page.dom.window.MouseEvent("contextmenu", { bubbles: true, cancelable: true })) })
    await page.click("messages-delete-message")
    await page.click("messages-confirm-delete-message")
    assert.deepEqual(page.deleted, ["m1"])
    assert.deepEqual(page.bodies(), ["Kirschkern im Schuh"])
  } finally {
    page.cleanup()
  }
})

test("row 1983: a right-click opens the menu though the browser marks a word by itself, but not on words the person marked", async () => {
  const page = await openConversation(["Birnbaum am Zaun", "Kirschkern im Schuh"])
  const text = page.bubble("Birnbaum am Zaun")
  const selection = page.doc.getSelection()!
  const press = () => act(async () => {
    text.dispatchEvent(Object.assign(new page.dom.window.MouseEvent("pointerdown", { bubbles: true, button: 2 }), { pointerType: "mouse", pointerId: 1 }))
  })
  const mark = () => selection.setBaseAndExtent(text.firstChild!, 0, text.firstChild!, 8)
  // True when the browser may still show its own menu.
  const menuEvent = async () => {
    let own = true
    await act(async () => { own = text.dispatchEvent(new page.dom.window.MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 })) })
    return own
  }
  const menu = () => page.doc.querySelector('[role="menu"][aria-label="Message actions"]')
  try {
    mark()
    await press()
    assert.equal(await menuEvent(), true, "marked words keep the browser's menu")
    assert.ok(!menu())
    assert.equal(selection.toString(), "Birnbaum")

    selection.removeAllRanges()
    await press()
    mark()
    assert.equal(await menuEvent(), false)
    assert.ok(menu(), "the word Safari marked is not the person's")
    assert.equal(selection.isCollapsed, true, "and does not keep the next right-click from the menu")
  } finally {
    page.cleanup()
  }
})

test("row 1983: the keyboard reaches each text, and the last one closes the conversation without an error", async () => {
  const page = await openConversation(["Birnbaum am Zaun", "Kirschkern im Schuh"])
  const key = (target: HTMLElement, name: string) => act(async () => {
    target.dispatchEvent(new page.dom.window.KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }))
  })
  try {
    assert.equal(page.bubble("Kirschkern im Schuh").tabIndex, 0)
    assert.equal(page.bubble("Birnbaum am Zaun").tabIndex, -1)
    await act(async () => page.bubble("Kirschkern im Schuh").focus())
    await key(page.bubble("Kirschkern im Schuh"), "ArrowUp")
    assert.ok(page.doc.activeElement === page.bubble("Birnbaum am Zaun"))
    for (const words of ["Birnbaum am Zaun", "Kirschkern im Schuh"]) {
      await key(page.bubble(words), "Enter")
      await page.click("messages-delete-message")
      await page.click("messages-confirm-delete-message")
    }
    assert.deepEqual(page.deleted, ["m1", "m2"])
    assert.ok(!page.doc.querySelector("[data-messages-thread-view]"), "nothing is left to show")
    assert.ok(!page.doc.querySelector(".messages-error-bar"))
  } finally {
    page.cleanup()
  }
})

test("a text whose time the modem does not know says so instead of a date", async () => {
  const { root, rootEl, cleanup } = setupDom()
  const at = new Date(2026, 11, 20, 10, 15).getTime()
  const thread: SmsThreadSummary = {
    thread_id: "t1", peer: "Delivery", can_reply: false, last_message_preview: "No time", last_message_at_ms: 0,
    unread_count: 0, last_message_direction: "inbound",
  }
  const text = (seq: number, timestamp_ms: number): SmsMessageRecord => ({
    seq, message_id: `m${seq}`, thread_id: "t1", peer: "Delivery", direction: "inbound", state: "received",
    body: `Text ${seq}`, timestamp_ms, sent_by: "peer",
  })
  const client = {
    kernelId: phoneKernel.id,
    status: async () => ({ sms_capable: true, unread_count: 0, threads_revision: 1 }),
    listThreads: async () => ({ threads: [thread], unread_count: 0 }),
    // The third text is an hour older than the second.
    getThread: async () => ({ thread, messages: [text(1, 0), text(2, at), text(3, at - 3_600_000)] }),
    listContacts: async () => [],
  } as unknown as KernelMessagesClient
  try {
    await act(async () => {
      root.render(<MessagesWindow client={client} initial={phoneKernel.id} initialThreadId="t1" kernels={[phoneKernel]} now={() => at} />)
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
    const times = (within: string) => [...rootEl.querySelectorAll(`${within} .messages-time`)].map(time => time.textContent)
    assert.equal(times("[data-messages-message-list]")[0], "Time not known")
    assert.equal(times("[data-messages-message-list]").length, 3)
    assert.equal(times(".messages-thread-meta")[0], "Time not known")
  } finally {
    cleanup()
  }
})

test("row 1968: a text locked with the Vault says so, and a text on the screen stays while it is read", async () => {
  const { dom, root, rootEl, cleanup } = setupDom()
  dom.window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} })) as never
  const { MessagesWindow } = await import("./messages-window.js")
  const { DataProvider } = await import("../../data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const record = { thread_id: "t1", peer: "+358401234567", timestamp_ms: 1_700_000_000_000, sent_by: "peer", state: "received", direction: "inbound" }
  const locked = { body: "", text_locked: "vault" }
  let read = false
  const thread = () => ({
    thread_id: "t1", peer: record.peer, contact_name: "Mia", can_reply: true, last_message_direction: "inbound",
    last_message_at_ms: record.timestamp_ms, unread_count: read ? 0 : 1,
    ...(read ? { last_message_preview: "", text_locked: "vault" } : { last_message_preview: "Come at six" }),
  })
  const opened: string[] = []
  const sent: string[] = []
  const client = {
    kernelId: "phone-1",
    status: async () => ({ sms_capable: true, unread_count: 1, threads_revision: 1, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] } }),
    listThreads: async () => ({ threads: [thread()], unread_count: read ? 0 : 1 }),
    getThread: async () => ({
      thread: thread(),
      messages: [
        { ...record, seq: 1, message_id: "old", ...locked },
        { ...record, seq: 2, message_id: "failed", direction: "outbound", sent_by: "person", state: "failed", ...locked },
        { ...record, seq: 3, message_id: "new", ...(read ? locked : { body: "Come at six" }) },
      ],
    }),
    listContacts: async () => [],
    markRead: async () => { read = true; return { thread_id: "t1", unread_count: 0 } },
    send: async (_to: string, body: string) => { sent.push(body); throw new Error("no") },
  } as never
  let push: (status: unknown) => void = () => {}
  const navigator = { watchKernelResource: (_kernel: unknown, _resource: unknown, _params: unknown, _options: unknown, next: (status: unknown) => void) => { push = next; return () => {} } } as never
  const render = (initialThreadId: string) => act(async () => root.render(
    <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
      <MessagesWindow navigator={navigator} client={client} initial={"phone-1" as KernelId} initialThreadId={initialThreadId} kernels={[phoneKernel]} onOpenVault={kernelId => { opened.push(kernelId) }} />
    </DataProvider>,
  ))
  const words = (id: string) => rootEl.querySelector(`[data-message-id="${id}"] .messages-bubble`)?.textContent
  try {
    await render("t1")
    await act(async () => {})
    assert.equal(read, true, "the open conversation is marked as read")
    assert.equal(words("old"), "Locked text")
    assert.equal(rootEl.querySelector('[data-action="messages-retry"]'), null, "a locked text cannot be sent again")
    assert.equal(rootEl.querySelector("[data-messages-locked]")?.querySelector("span")?.textContent, "Unlock the Vault to read the locked texts.")
    await act(async () => { rootEl.querySelector<HTMLButtonElement>('[data-action="messages-open-vault"]')!.click() })
    assert.deepEqual(opened, ["phone-1"])

    // The phone reports the read text as locked now; it stays while the conversation is open.
    const status = { sms_capable: true, unread_count: 0, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] } }
    await act(async () => push({ ...status, threads_revision: 2 }))
    await act(async () => push({ ...status, threads_revision: 3 }))
    assert.equal(words("new"), "Come at six")
    assert.equal(rootEl.querySelector(".messages-thread-preview")?.textContent, "Locked text")
    assert.deepEqual(sent, [])
  } finally {
    cleanup()
  }
})

test("row 1600: Messages shows Loading conversations… while initial threads load instead of flashing No conversations yet.", async () => {
  const { rootEl, root, cleanup } = setupDom()
  let resolveThreads!: (value: { threads: readonly never[]; unread_count: number }) => void
  const pendingThreads = new Promise<{ threads: readonly never[]; unread_count: number }>(resolve => { resolveThreads = resolve })
  const client = {
    kernelId: "phone-1",
    status: async () => ({ sms_capable: true, unread_count: 0, threads_revision: 1, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] } }),
    listThreads: () => pendingThreads,
    getThread: async () => ({ thread: null, messages: [] }),
    listContacts: async () => [],
  } as never
  const navigator = { watchKernelResource: () => () => {} } as never
  try {
    await act(async () => root.render(
      <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
        <MessagesWindow navigator={navigator} client={client} initial={"phone-1" as KernelId} kernels={[phoneKernel]} />
      </DataProvider>,
    ))
    assert.ok(rootEl.textContent?.includes("Loading conversations…"), "pending thread list shows Loading conversations…")
    assert.equal(rootEl.querySelector("[data-messages-empty]"), null, "must not flash No conversations yet while threads are loading")

    await act(async () => { resolveThreads({ threads: [], unread_count: 0 }); await pendingThreads })
    await act(async () => {})
    assert.ok(rootEl.querySelector("[data-messages-empty]"), "settled empty list shows No conversations yet")
  } finally {
    cleanup()
  }
})

test("row 1600: reopening Messages or returning to a visited thread renders cached threads and messages immediately from DataStore", async () => {
  const { rootEl, root, cleanup } = setupDom()
  const store = createDataStore({ principal: "person-1", persistence: null })
  const status = { sms_capable: true, unread_count: 0, threads_revision: 1, rules: { default_rule: { mode: "off" as const, instruction: "" }, contact_rules: [] } }
  const t1: SmsThreadSummary = { thread_id: "t1", peer: "+491705550101", contact_name: "Ana", can_reply: true, last_message_preview: "Come at six", last_message_at_ms: 1000, unread_count: 0, last_message_direction: "inbound" }
  const t2: SmsThreadSummary = { thread_id: "t2", peer: "+491705550102", contact_name: "Ben", can_reply: true, last_message_preview: "See you tomorrow", last_message_at_ms: 900, unread_count: 0, last_message_direction: "inbound" }
  const m1: SmsMessageRecord = { seq: 1, message_id: "m1", thread_id: "t1", peer: "+491705550101", direction: "inbound", state: "received", body: "Come at six", timestamp_ms: 1000, sent_by: "peer" }
  const m2: SmsMessageRecord = { seq: 1, message_id: "m2", thread_id: "t2", peer: "+491705550102", direction: "inbound", state: "received", body: "See you tomorrow", timestamp_ms: 900, sent_by: "peer" }

  let hangReads = false
  const client = {
    kernelId: "phone-1",
    status: () => (hangReads ? new Promise(() => {}) : Promise.resolve(status)),
    listThreads: () => (hangReads ? new Promise(() => {}) : Promise.resolve({ threads: [t1, t2], unread_count: 0 })),
    getThread: (threadId: string) => (hangReads ? new Promise(() => {}) : Promise.resolve(threadId === "t1" ? { thread: t1, messages: [m1] } : { thread: t2, messages: [m2] })),
    listContacts: async () => [],
    markRead: async () => ({ thread_id: "t1", unread_count: 0 }),
  } as never
  const navigator = { watchKernelResource: () => () => {} } as never

  try {
    // 1. Cold open: load threads + t1 into shared DataStore.
    await act(async () => root.render(
      <DataProvider store={store}>
        <MessagesWindow key="first" navigator={navigator} client={client} initial={"phone-1" as KernelId} initialThreadId="t1" kernels={[phoneKernel]} />
      </DataProvider>,
    ))
    await act(async () => {})
    assert.ok(rootEl.textContent?.includes("Come at six"), "cold open loads thread t1")

    // 2. Close Messages, stall all kernel reads, and reopen: cached status, threads, and t1 messages must render immediately.
    await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
    hangReads = true
    await act(async () => root.render(
      <DataProvider store={store}>
        <MessagesWindow key="second" navigator={navigator} client={client} initial={"phone-1" as KernelId} initialThreadId="t1" kernels={[phoneKernel]} />
      </DataProvider>,
    ))
    assert.ok(rootEl.querySelector('[data-thread-id="t1"]'), "warm reopen renders cached thread list immediately")
    assert.ok(rootEl.querySelector('[data-thread-id="t2"]'), "warm reopen renders all cached threads immediately")
    assert.ok(rootEl.textContent?.includes("Come at six"), "warm reopen renders cached thread messages immediately without waiting on kernel")
    assert.equal(rootEl.textContent?.includes("Loading messages…"), false, "warm reopen must not flash Loading messages… when cached")
  } finally {
    cleanup()
  }
})

test("row 1600: deleting a conversation forgets its cached detail so sending to the same peer never resurrects deleted messages", async () => {
  const { rootEl, root, cleanup } = setupDom()
  const store = createDataStore({ principal: "person-1", persistence: null })
  const status = { sms_capable: true, unread_count: 0, threads_revision: 1, rules: { default_rule: { mode: "off" as const, instruction: "" }, contact_rules: [] } }
  const peer = "+491705550101"
  const oldThread: SmsThreadSummary = { thread_id: "t1", peer, contact_name: "Ana", can_reply: true, last_message_preview: "Old deleted secret", last_message_at_ms: 1000, unread_count: 0, last_message_direction: "inbound" }
  const oldMessage: SmsMessageRecord = { seq: 1, message_id: "m-old", thread_id: "t1", peer, direction: "inbound", state: "received", body: "Old deleted secret", timestamp_ms: 1000, sent_by: "peer" }
  const newThread: SmsThreadSummary = { thread_id: "t1", peer, contact_name: "Ana", can_reply: true, last_message_preview: "Fresh hello", last_message_at_ms: 2000, unread_count: 0, last_message_direction: "outbound" }
  const newMessage: SmsMessageRecord = { seq: 1, message_id: "m-new", thread_id: "t1", peer, direction: "outbound", state: "sent", body: "Fresh hello", timestamp_ms: 2000, sent_by: "person" }

  let deleted = false
  let stallDetailAfterDelete = false
  const client = {
    kernelId: "phone-1",
    status: async () => status,
    listThreads: async () => ({ threads: deleted ? [] : [oldThread], unread_count: 0 }),
    getThread: () => (stallDetailAfterDelete ? new Promise(() => {}) : Promise.resolve({ thread: oldThread, messages: [oldMessage] })),
    deleteThread: async () => { deleted = true; return { deleted: true, unread_count: 0 } },
    send: async () => ({ thread: newThread, message: newMessage }),
    listContacts: async () => [],
    markRead: async () => ({ thread_id: "t1", unread_count: 0 }),
  } as never
  const navigator = { watchKernelResource: () => () => {} } as never

  try {
    await act(async () => root.render(
      <DataProvider store={store}>
        <MessagesWindow navigator={navigator} client={client} initial={"phone-1" as KernelId} initialThreadId="t1" kernels={[phoneKernel]} />
      </DataProvider>,
    ))
    await act(async () => {})
    assert.ok(rootEl.textContent?.includes("Old deleted secret"), "visited thread is cached")

    // Delete the conversation via the real UI flow.
    await act(async () => { rootEl.querySelector<HTMLButtonElement>('[data-action="messages-thread-menu"]')!.click() })
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-action="messages-delete-thread"]')!.click() })
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-action="messages-confirm-delete"]')!.click() })
    await act(async () => {})
    assert.equal(store.view(messagesThreadDetailResource, "phone-1" as KernelId, { threadId: "t1" }).state, "never-loaded", "deleted thread detail must be forgotten from DataStore")

    // Now stall detail reads and start a new message to the same peer (deterministic same thread_id "t1").
    stallDetailAfterDelete = true
    await act(async () => { rootEl.querySelector<HTMLButtonElement>('[data-action="messages-compose"]')!.click() })
    const toInput = rootEl.querySelector<HTMLInputElement>("[data-messages-to-input]")!
    const bodyInput = rootEl.querySelector<HTMLTextAreaElement>("[data-messages-compose-body]")!
    const nativeInput = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!
    const nativeTextarea = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!
    await act(async () => {
      nativeInput.call(toInput, peer)
      toInput.dispatchEvent(new window.Event("input", { bubbles: true }))
      nativeTextarea.call(bodyInput, "Fresh hello")
      bodyInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    })
    await act(async () => { rootEl.querySelector<HTMLButtonElement>('[data-action="messages-compose-send"]')!.click() })
    await act(async () => {})

    assert.ok(rootEl.textContent?.includes("Fresh hello"), "newly sent message is shown")
    assert.equal(rootEl.textContent?.includes("Old deleted secret"), false, "deleted conversation history must never reappear on send when detail refresh is delayed")
  } finally {
    cleanup()
  }
})
