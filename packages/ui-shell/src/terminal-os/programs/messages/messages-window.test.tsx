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
