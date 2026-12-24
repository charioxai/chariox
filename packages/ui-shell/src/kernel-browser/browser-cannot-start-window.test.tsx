// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"

// Row 2089: a Room's Browser window draws no failure notice, so the empty window itself must say why the browser cannot start.
const refused = (message: string) => new BrowserKernelRequestError({ code: "local_transport_error", message: `local transport \`kernel_browser\` failed: browser controller \`host.browser\` failed with ${message}` })

test("row 2089: a Room's empty Browser window says why the browser cannot start, above Try again", async t => {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  const values: Record<string, unknown> = {
    window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Element: dom.window.Element, Node: dom.window.Node, CustomEvent: dom.window.CustomEvent,
    requestAnimationFrame: dom.window.requestAnimationFrame.bind(dom.window), cancelAnimationFrame: dom.window.cancelAnimationFrame.bind(dom.window),
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true,
  }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  let unmount = async () => {}
  t.after(async () => {
    await unmount()
    for (const [key, old] of before) if (old) Object.defineProperty(globalThis, key, old); else delete (globalThis as Record<string, unknown>)[key]
    dom.window.close()
  })

  let running = false
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    if (running) return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
    throw refused(request.KernelBrowser.command.op === "start"
      ? "kernel_browser_failed: MP-08: the browser cannot start because the program pivot_root is missing on this machine. Install the package that has it (util-linux, on Ubuntu 26.04 util-linux-extra), then retry"
      : "browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser")
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.refreshWindowAccess(true)
  await controller.openHome()

  const { createRoot } = await import("react-dom/client")
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  unmount = () => act(async () => { root.unmount() })
  const empty = () => dom.window.document.querySelector(".kernel-browser-empty")
  const reason = () => empty()?.querySelector("[role=alert]")
  assert.equal(reason()?.textContent, "The browser cannot start because the program pivot_root is missing on this machine. Install the package that has it: util-linux, on Ubuntu 26.04 util-linux-extra.")
  assert.equal(reason()?.nextElementSibling?.getAttribute("aria-label"), "Try again")

  // an agent started it meanwhile: the old reason must not stay
  running = true
  await act(async () => { await controller.refreshWindowAccess(true) })
  assert.equal(controller.cannotStart, null)
  assert.equal(reason() ?? null, null)
})
