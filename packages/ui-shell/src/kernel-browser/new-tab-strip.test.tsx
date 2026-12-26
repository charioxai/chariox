// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"

function setupDom(t: test.TestContext) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  dom.window.Element.prototype.scrollIntoView = () => {}
  const values: Record<string, unknown> = {
    window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Element: dom.window.Element, Node: dom.window.Node, CustomEvent: dom.window.CustomEvent,
    requestAnimationFrame: dom.window.requestAnimationFrame.bind(dom.window), cancelAnimationFrame: dom.window.cancelAnimationFrame.bind(dom.window),
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true,
  }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  const cleanups: Array<() => Promise<void> | void> = []
  t.after(async () => {
    for (const fn of cleanups.reverse()) await fn()
    for (const [key, old] of before) if (old) Object.defineProperty(globalThis, key, old); else delete (globalThis as Record<string, unknown>)[key]
    dom.window.close()
  })
  return { dom, onCleanup: (fn: () => Promise<void> | void) => { cleanups.push(fn) } }
}

const tab1 = { tab_id: "tab-1", url: "https://example.test/", title: "Example", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
const tab2 = { tab_id: "tab-2", url: "https://www.google.com/", title: "Google", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }

test("row 2034: pressing New tab shows the new tab slot immediately so + does not jump when the machine answers", async t => {
  const { dom, onCleanup } = setupDom(t)
  let resolveOpen: ((value: unknown) => void) | null = null
  const tabs = [tab1]
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const op = request?.KernelBrowser?.command?.op
      if (op === "state" || op === "window_access") {
        return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs } } } as T
      }
      if (op === "open") {
        return await new Promise<T>(resolve => { resolveOpen = resolve as (value: unknown) => void })
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab").length, 1, "starts with one tab")

  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.kernel-browser-new-tab")
  assert.ok(newTabBtn, "renders desktop New tab + button")

  // Press + while the machine's open response is still in flight.
  await act(async () => { newTabBtn.click() })
  assert.ok(resolveOpen, "dispatched open command")

  const tabsDuringOpen = [...dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-tab")]
  assert.equal(tabsDuringOpen.length, 2, "new tab slot appears immediately on press so + moves at press time, not 170 ms later")
  assert.equal(tabsDuringOpen[0]!.hasAttribute("data-selected"), false, "previous tab yields selection while opening")
  assert.equal(tabsDuringOpen[0]!.querySelector('[role="tab"]')?.getAttribute("tabindex"), "0", "previous tab stays keyboard-focusable while pending tab is disabled")
  assert.equal(tabsDuringOpen[1]!.hasAttribute("data-selected"), true, "pending new tab takes selection at the end of the strip")
  assert.equal(tabsDuringOpen[1]!.querySelector('[role="tab"]')?.getAttribute("aria-busy"), "true")

  // A repeated Ctrl+T while open() is still in flight must not cancel the pending tab slot.
  const winEl = dom.window.document.querySelector<HTMLElement>(".kernel-browser-window")!
  await act(async () => {
    winEl.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "t", ctrlKey: true, bubbles: true, cancelable: true }))
    await Promise.resolve()
  })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab").length, 2, "Ctrl+T while busy keeps the pending slot intact")

  // Now the machine answers with the real tab-2: tab count stays 2 (0 px shift of +).
  await act(async () => {
    tabs.push(tab2)
    resolveOpen!({ KernelBrowser: { result: { generation: 1, tab_id: "tab-2", active_tab_id: "tab-2", tabs: [...tabs] } } })
    await Promise.resolve()
  })

  const tabsAfterOpen = [...dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-tab")]
  assert.equal(tabsAfterOpen.length, 2, "real tab replaces pending slot without shifting +")
  assert.equal(tabsAfterOpen[1]!.hasAttribute("data-selected"), true)
  assert.equal(tabsAfterOpen[1]!.querySelector('[role="tab"]')?.getAttribute("data-tab-id"), "tab-2")
  assert.equal(tabsAfterOpen[1]!.querySelector('[role="tab"]')?.getAttribute("aria-busy"), null)
})

test("row 2034: failed New tab press removes the pending slot and restores previous tab selection", async t => {
  const { dom, onCleanup } = setupDom(t)
  let rejectOpen: ((reason?: unknown) => void) | null = null
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const op = request?.KernelBrowser?.command?.op
      if (op === "open") {
        return await new Promise<T>((_resolve, reject) => { rejectOpen = reject })
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: "tab-1", tabs: [tab1] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.kernel-browser-new-tab")!

  await act(async () => { newTabBtn.click() })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab").length, 2)

  await act(async () => {
    rejectOpen!(new Error("tab limit reached"))
    await Promise.resolve()
  })
  const tabsAfterFailure = [...dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-tab")]
  assert.equal(tabsAfterFailure.length, 1, "pending slot clears after open fails")
  assert.equal(tabsAfterFailure[0]!.hasAttribute("data-selected"), true, "previous tab regains selection")
})
