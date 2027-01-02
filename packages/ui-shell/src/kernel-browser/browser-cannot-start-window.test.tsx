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
  const reason = () => empty()?.querySelector("[role=alert] .kernel-browser-empty-message")
  assert.equal(reason()?.textContent, "The browser cannot start because the program pivot_root is missing on this machine. Install the package that has it: util-linux, on Ubuntu 26.04 util-linux-extra.")
  assert.equal(reason()?.nextElementSibling?.textContent, "Try again")

  // an agent started it meanwhile: the old reason must not stay
  running = true
  await act(async () => { await controller.refreshWindowAccess(true) })
  assert.equal(controller.cannotStart, null)
  assert.ok((reason() ?? null) === null)
})

test("row 548: restarting with an error stays a plain status notice with no empty-pane role=alert", async t => {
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

  const controller = new KernelBrowserController({ client: () => null, bindingKey: () => "owner/kernel" }) as any
  controller.restarting = true
  controller.error = "Your input was not delivered because the browser took too long to answer. Try again."

  const { createRoot } = await import("react-dom/client")
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  unmount = () => act(async () => { root.unmount() })

  assert.ok(dom.window.document.querySelector("[role='alert']") === null, "restarting never draws an empty-pane role=alert")
  assert.match(dom.window.document.querySelector("[role='status']")?.textContent ?? "", /restarting/i)
})

test("row 548 / 2089: permanent cannotStart clears restarting and shows the reason instead of restarting forever", async t => {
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

  let activeClient: UserAppKernelClient | null = null
  const failingClient: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>() {
    throw refused("kernel_browser_failed: MP-08: the browser cannot start because the program pivot_root is missing on this machine. Install the package that has it (util-linux, on Ubuntu 26.04 util-linux-extra), then retry")
  } }
  const controller = new KernelBrowserController({ client: () => activeClient, bindingKey: () => "owner/kernel" }) as any
  controller.restarting = true
  controller.cannotStart = "The browser cannot start because the program pivot_root is missing on this machine."
  controller.error = controller.cannotStart

  const { createRoot } = await import("react-dom/client")
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  unmount = () => act(async () => { root.unmount() })

  const reason = () => dom.window.document.querySelector(".kernel-browser-empty [role='alert'] .kernel-browser-empty-message")
  assert.equal(reason()?.textContent, "The browser cannot start because the program pivot_root is missing on this machine.")
  assert.ok(dom.window.document.querySelector("[role='status']") === null, "restarting notice does not stay once cannotStart is set")

  // Controller path: restarting cleared when a state read reports a permanent cannotStart reason.
  activeClient = failingClient
  controller.restarting = true
  controller.cannotStart = null
  controller.error = null
  await act(async () => { await controller.refreshWindowAccess(true) })
  assert.equal(controller.restarting, false)
  assert.equal(reason()?.textContent, "The browser cannot start because the program pivot_root is missing on this machine. Install the package that has it: util-linux, on Ubuntu 26.04 util-linux-extra.")
  assert.ok(dom.window.document.querySelector("[role='status']") === null)
})

test("row 2153: when user.max_user_namespaces=0, the empty Browser window names that setting instead of advising Chariox Setup", async t => {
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

  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    throw refused(request.KernelBrowser.command.op === "start"
      ? "kernel_browser_failed: MP-08: Linux permits no user namespaces on this machine (user.max_user_namespaces=0). Raise user.max_user_namespaces above 0, then retry"
      : "browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser")
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.refreshWindowAccess(true)
  await controller.openHome()

  const { createRoot } = await import("react-dom/client")
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  unmount = () => act(async () => { root.unmount() })
  const text = dom.window.document.querySelector(".kernel-browser-empty [role=alert] .kernel-browser-empty-message")?.textContent ?? ""
  assert.equal(text, "The browser cannot start because Linux permits no user namespaces on this machine (user.max_user_namespaces=0). Raise user.max_user_namespaces above 0.")
  assert.doesNotMatch(text, /Chariox Setup/)
})
