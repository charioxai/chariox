// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { KernelId, KernelMessagesClient, OutlineKernel, SmsMessageRecord } from "@chariox/terminal-domain"
import { useAppVisibility } from "../../data/use-messages-unread.js"
import { MachineServicesContext } from "../../data/use-machine-services.js"
import { SelectedMachineContext } from "../../selected-machine.js"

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
    listContacts: async () => [],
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
