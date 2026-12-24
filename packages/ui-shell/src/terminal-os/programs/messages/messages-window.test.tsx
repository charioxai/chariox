// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { KernelId, KernelMessagesClient, OutlineKernel, SmsMessageRecord, SmsThreadSummary } from "@chariox/terminal-domain"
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
