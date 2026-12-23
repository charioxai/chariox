// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"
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
