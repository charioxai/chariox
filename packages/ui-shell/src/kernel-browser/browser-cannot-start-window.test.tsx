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
  assert.equal(reason() ?? null, null)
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

test("row 2647: two Browser windows show the machine-named macOS key store notice without extra buttons and both open by themselves once answered", async t => {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  if (!dom.window.Element.prototype.scrollIntoView) dom.window.Element.prototype.scrollIntoView = () => {}
  const values: Record<string, unknown> = {
    window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Element: dom.window.Element, Node: dom.window.Node, CustomEvent: dom.window.CustomEvent,
    requestAnimationFrame: dom.window.requestAnimationFrame.bind(dom.window), cancelAnimationFrame: dom.window.cancelAnimationFrame.bind(dom.window),
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true,
  }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  const unmounts: Array<() => Promise<void>> = []
  t.after(async () => {
    for (const u of unmounts) await u()
    for (const [key, old] of before) if (old) Object.defineProperty(globalThis, key, old); else delete (globalThis as Record<string, unknown>)[key]
    dom.window.close()
  })

  let blocked = true
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 1124, async send<T>(request: any) {
    const op = request.KernelBrowser?.command?.op
    if (blocked && (op === "state" || op === "state_wait" || op === "start" || op === "open" || op === "mirror_subscribe")) {
      throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
    }
    return {
      KernelBrowser: {
        result: {
          generation: 1,
          active_tab_id: "tab-1",
          tabs: [{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example Domain" }],
          dialogs: [],
        },
      },
    } as T
  } }

  const c1 = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac", machineName: () => "Studio Mac" })
  const c2 = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac", machineName: () => "Studio Mac" })
  t.after(() => { c1.dispose(); c2.dispose() })
  await c1.refreshWindowAccess(true)
  await c2.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const div1 = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const div2 = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const r1 = createRoot(div1)
  const r2 = createRoot(div2)
  await act(async () => {
    r1.render(<KernelBrowserModal controller={c1} open embedded />)
    r2.render(<KernelBrowserModal controller={c2} open embedded />)
  })
  unmounts.push(() => act(async () => { r1.unmount() }), () => act(async () => { r2.unmount() }))

  const want = "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself."
  for (const [label, el] of [["window 1", div1], ["window 2", div2]] as const) {
    const status = el.querySelector(".kernel-browser-page [role=status]")?.textContent ?? ""
    assert.equal(status, want, `${label} must show the machine-named macOS key store notice`)
    assert.equal(el.querySelector(".kernel-browser-empty-failed"), null, `${label} must not show an alert or extra button`)
    assert.doesNotMatch(el.textContent ?? "", /Loading page…|on this Mac/)
  }

  // Answer the macOS key store window -> both windows recover automatically without clicking any button.
  blocked = false
  await act(async () => {
    await c1.refreshWindowAccess(true)
    await c2.refreshWindowAccess(true)
  })
  assert.equal(c1.current?.tab.url, "https://example.com/")
  assert.equal(c2.current?.tab.url, "https://example.com/")
  assert.equal(c1.keychainWaiting, null)
  assert.equal(c2.keychainWaiting, null)
})

test("row 2647: an already-open tab hitting macOS key store wait replaces Loading page with the machine-named status once and clears on recovery", async t => {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  dom.window.Element.prototype.scrollIntoView = () => {}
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

  let blocked = false
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 1124, async send<T>(request: any) {
    const op = request.KernelBrowser?.command?.op
    if (blocked && (op === "state" || op === "state_wait" || op === "mirror_subscribe")) {
      throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
    }
    return {
      KernelBrowser: {
        result: {
          generation: 1,
          active_tab_id: "tab-1",
          tabs: [{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example Domain" }],
          dialogs: [],
        },
      },
    } as T
  } }

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac", machineName: () => "Studio Mac" })
  t.after(() => controller.dispose())
  await controller.refreshWindowAccess(true)
  assert.equal(controller.current?.tab.tab_id, "tab-1")

  const { createRoot } = await import("react-dom/client")
  const div = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(div)
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  unmount = () => act(async () => { root.unmount() })

  // Now Keychain blocks on first navigation -> state poll sees browser_macos_keychain_waiting.
  blocked = true
  await act(async () => { await controller.refreshWindowAccess(true) })

  const want = "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself."
  const statuses = [...div.querySelectorAll(".kernel-browser-page [role=status]")].map(el => el.textContent?.trim()).filter(Boolean)
  assert.deepEqual(statuses, [want], "must show the machine-named macOS key store notice exactly once and never Loading page…")
  assert.doesNotMatch(div.textContent ?? "", /Loading page…|on this Mac/)

  // Recovery clears the status automatically.
  blocked = false
  await act(async () => { await controller.refreshWindowAccess(true) })
  assert.equal(controller.keychainWaiting, null)
})

test("row 2647: startup Keychain wait auto-recovers via op=start on both the initial stopped window and a second joining window", async t => {
  // Mirrors kernel-browser-host.mjs:730-733: op="state" (allowStart=false) keeps throwing
  // browser_macos_keychain_waiting until an op="start" (allowStart=true) completes finishStartup().
  let keychainOpen = true
  let started = false
  const tabs: Array<{ tab_id: string; document_id: string; url: string; title: string }> = []
  let startCalls = 0

  const makeClient = (): UserAppKernelClient => ({
    localDaemonProtocolVersion: 1124,
    async send<T>(request: any) {
      const op = request.KernelBrowser?.command?.op
      if (op === "start") {
        startCalls++
        if (keychainOpen) {
          throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        }
        started = true
        return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[0]?.tab_id ?? null, tabs, dialogs: [] } } } as T
      }
      if (op === "open") {
        if (!started) throw refused("browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser")
        const tab = { tab_id: `tab-${tabs.length + 1}`, document_id: `doc-${tabs.length + 1}`, url: "https://example.com/", title: "Example Domain" }
        tabs.push(tab)
        return { KernelBrowser: { result: { generation: 1, tab_id: tab.tab_id, active_tab_id: tab.tab_id, tabs, dialogs: [] } } } as T
      }
      if (op === "state" || op === "state_wait") {
        if (!started && startCalls === 0) {
          throw refused("browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser")
        }
        if (!started) {
          throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        }
        return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[0]?.tab_id ?? null, tabs, dialogs: [] } } } as T
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[0]?.tab_id ?? null, tabs, dialogs: [] } } } as T
    },
  })

  const waitUntil = async (predicate: () => boolean, timeoutMs = 4000) => {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
      if (predicate()) return true
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    return predicate()
  }

  const client = makeClient()

  // Case 1: Fresh window opens from stopped -> state returns browser_unavailable -> openHome() calls op="start" -> Keychain blocks.
  const c1 = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac", machineName: () => "Studio Mac" })
  t.after(() => c1.dispose())
  await c1.refreshWindowAccess(true)
  assert.equal(startCalls, 0)
  await c1.openHome()
  assert.equal(c1.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
  assert.equal(startCalls, 1)

  // Unblock Keychain: scheduleKeychainRetry() must retry op="start" on its own and open the home tab.
  keychainOpen = false
  assert.equal(await waitUntil(() => c1.keychainWaiting === null && c1.current !== null), true,
    "initial stopped window must auto-recover via op=start when Keychain is answered")
  assert.equal(c1.current?.tab.url, "https://example.com/")
  assert.ok(startCalls >= 2)

  // Case 2: Second/reloaded window joins while startup Keychain is already waiting (state throws browser_macos_keychain_waiting).
  keychainOpen = true
  started = false
  tabs.length = 0
  startCalls = 1 // host is already in startup Keychain wait from another caller
  const c2 = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac", machineName: () => "Studio Mac" })
  t.after(() => c2.dispose())
  await c2.refreshWindowAccess(true)
  assert.equal(c2.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
  assert.equal(startCalls, 1)

  // Unblock Keychain: joining window's timer must also retry op="start" and recover without manual intervention.
  keychainOpen = false
  assert.equal(await waitUntil(() => c2.keychainWaiting === null && c2.current !== null), true,
    "second/reloaded window must auto-recover via op=start when Keychain is answered")
  assert.equal(c2.current?.tab.url, "https://example.com/")
  assert.ok(startCalls >= 2)
})

test("row 2647: navigate(url) on an empty controller while Keychain waits auto-opens the requested URL once answered", async t => {
  let keychainOpen = true
  const tabs: Array<{ tab_id: string; url: string; title: string; can_go_back: boolean; can_go_forward: boolean; active: boolean }> = []
  const waitUntil = async (fn: () => boolean, timeoutMs = 4000) => {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
      if (fn()) return true
      await new Promise(resolve => setTimeout(resolve, 25))
    }
    return fn()
  }
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 492,
    send: async <T,>(request: unknown): Promise<T> => {
      const cmd = ((request as Record<string, unknown>).KernelBrowser as { command: { op: string; url?: string } }).command
      if (cmd.op === "state" || cmd.op === "state_wait") {
        if (keychainOpen) {
          throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        }
        return { KernelBrowser: { result: { generation: tabs.length ? 3 : 0, tabs, active_tab_id: tabs[0]?.tab_id ?? null, revision: `r${tabs.length}`, ...(tabs.length ? {} : { stopped: true }) } } } as T
      }
      if (cmd.op === "open") {
        if (keychainOpen) {
          throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        }
        const url = cmd.url ?? "https://example.com/"
        tabs.splice(0, tabs.length, { tab_id: "host-tab-typed", url, title: "Typed", can_go_back: false, can_go_forward: false, active: true })
        return { KernelBrowser: { result: { generation: 3, tab_id: "host-tab-typed", active_tab_id: "host-tab-typed", tabs } } } as T
      }
      return { KernelBrowser: { result: { generation: 3, tabs } } } as T
    },
  }
  const c = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac", machineName: () => "Studio Mac" })
  t.after(() => c.dispose())
  await c.navigate("https://typed.example/path")
  assert.equal(c.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
  assert.equal(c.current, null)

  // Answer Keychain: the timer must reopen the typed URL directly even though homeSuperseded is true.
  keychainOpen = false
  assert.equal(await waitUntil(() => c.keychainWaiting === null && c.current !== null), true,
    "navigate(url) on an empty controller must auto-open the requested URL once Keychain is answered")
  const opened = c.current as { tab: { url: string } } | null
  assert.equal(opened?.tab.url, "https://typed.example/path")
})

test("row 2647: navigate(url) with watch() running, two typed URLs, and home-waiting over 2 restored tabs", async t => {
  const waitUntil = async (fn: () => boolean, timeoutMs = 4500) => {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
      if (fn()) return true
      await new Promise(resolve => setTimeout(resolve, 25))
    }
    return fn()
  }

  // 1. watch() running every 1.5 s while Keychain waits on a typed URL: state read clears waiting without losing URL.
  {
    let keychainOpen = true
    const openedUrls: string[] = []
    const tabs: Array<{ tab_id: string; url: string; title: string; can_go_back: boolean; can_go_forward: boolean; active: boolean }> = []
    const client: UserAppKernelClient = {
      localDaemonProtocolVersion: 492,
      send: async <T,>(request: unknown): Promise<T> => {
        const cmd = ((request as Record<string, unknown>).KernelBrowser as { command: { op: string; url?: string } }).command
        if (cmd.op === "state" || cmd.op === "state_wait") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          return { KernelBrowser: { result: { generation: 3, tabs, active_tab_id: tabs[0]?.tab_id ?? null, revision: `r${tabs.length}` } } } as T
        }
        if (cmd.op === "open") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          const url = cmd.url ?? "https://example.com/"
          openedUrls.push(url)
          tabs.splice(0, tabs.length, { tab_id: `tab-${openedUrls.length}`, url, title: "Typed", can_go_back: false, can_go_forward: false, active: true })
          return { KernelBrowser: { result: { generation: 3, tab_id: tabs[0]!.tab_id, active_tab_id: tabs[0]!.tab_id, tabs } } } as T
        }
        return { KernelBrowser: { result: { generation: 3, tabs } } } as T
      },
    }
    const c = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac-watch", machineName: () => "Studio Mac" })
    const stopWatch = c.watch(() => false)
    t.after(() => { stopWatch(); c.dispose() })
    await c.navigate("https://watched.example/one")
    assert.equal(c.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")

    // First state read from watch() succeeds before timer fires; must still open the typed URL exactly once.
    keychainOpen = false
    await c.refreshWindowAccess(true)
    assert.equal(await waitUntil(() => c.keychainWaiting === null && c.current !== null), true,
      "watch() clearing keychainWaiting must still open the typed URL")
    assert.deepEqual(openedUrls, ["https://watched.example/one"])
    assert.equal((c.current as { tab: { url: string } } | null)?.tab.url, "https://watched.example/one")
  }

  // 2. Two addresses typed one after another while Keychain waits: only the last opens once answered.
  {
    let keychainOpen = true
    const openedUrls: string[] = []
    const tabs: Array<{ tab_id: string; url: string; title: string; can_go_back: boolean; can_go_forward: boolean; active: boolean }> = []
    const client: UserAppKernelClient = {
      localDaemonProtocolVersion: 492,
      send: async <T,>(request: unknown): Promise<T> => {
        const cmd = ((request as Record<string, unknown>).KernelBrowser as { command: { op: string; url?: string } }).command
        if (cmd.op === "state" || cmd.op === "state_wait") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          return { KernelBrowser: { result: { generation: 4, tabs, active_tab_id: tabs[0]?.tab_id ?? null, revision: `r${tabs.length}` } } } as T
        }
        if (cmd.op === "open") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          const url = cmd.url ?? "https://example.com/"
          openedUrls.push(url)
          tabs.push({ tab_id: `tab-${openedUrls.length}`, url, title: "Typed", can_go_back: false, can_go_forward: false, active: true })
          return { KernelBrowser: { result: { generation: 4, tab_id: tabs[tabs.length - 1]!.tab_id, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs } } } as T
        }
        return { KernelBrowser: { result: { generation: 4, tabs } } } as T
      },
    }
    const c = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac-two", machineName: () => "Studio Mac" })
    t.after(() => c.dispose())
    await c.navigate("https://first.example/")
    await c.navigate("https://second.example/")
    assert.equal(c.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")

    keychainOpen = false
    assert.equal(await waitUntil(() => c.keychainWaiting === null && c.current !== null), true,
      "only the latest typed URL must open after Keychain is answered")
    assert.deepEqual(openedUrls, ["https://second.example/"])
    assert.equal((c.current as { tab: { url: string } } | null)?.tab.url, "https://second.example/")
  }

  // 3. Home page open() waiting while Browser restores two Tabs: two Tabs after the answer, not three.
  {
    let keychainOpen = true
    let openCalls = 0
    const restoredTabs = [
      { tab_id: "restored-1", url: "https://one.example/", title: "One", can_go_back: false, can_go_forward: false, active: true },
      { tab_id: "restored-2", url: "https://two.example/", title: "Two", can_go_back: false, can_go_forward: false, active: false },
    ]
    const client: UserAppKernelClient = {
      localDaemonProtocolVersion: 492,
      send: async <T,>(request: unknown): Promise<T> => {
        const cmd = ((request as Record<string, unknown>).KernelBrowser as { command: { op: string; url?: string } }).command
        if (cmd.op === "start") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          return { KernelBrowser: { result: { generation: 5, active_tab_id: "restored-1", tabs: restoredTabs, dialogs: [] } } } as T
        }
        if (cmd.op === "state" || cmd.op === "state_wait") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          return { KernelBrowser: { result: { generation: 5, active_tab_id: "restored-1", tabs: restoredTabs, dialogs: [] } } } as T
        }
        if (cmd.op === "open") {
          if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
          openCalls++
          restoredTabs.push({ tab_id: `extra-${openCalls}`, url: cmd.url ?? "https://extra.example/", title: "Extra", can_go_back: false, can_go_forward: false, active: true })
          return { KernelBrowser: { result: { generation: 5, tab_id: `extra-${openCalls}`, active_tab_id: `extra-${openCalls}`, tabs: restoredTabs } } } as T
        }
        return { KernelBrowser: { result: { generation: 5, tabs: restoredTabs } } } as T
      },
    }
    const c = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac-home", machineName: () => "Studio Mac" })
    t.after(() => c.dispose())
    await c.open()
    assert.equal(c.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")

    keychainOpen = false
    assert.equal(await waitUntil(() => c.keychainWaiting === null && c.tabs.length === 2 && c.current !== null), true,
      "home open() waiting on Keychain must restore the two existing tabs without opening a third home tab")
    assert.equal(openCalls, 0, "home open() must not be replayed as a typed URL beside restored tabs")
    assert.equal(c.tabs.length, 2)
  }
})

test("row 2647: closing Browser while waiting for Keychain never sends retry open(url) and never opens the typed URL after answer", async t => {
  let keychainOpen = true
  let startCalls = 0
  const openUrls: string[] = []
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 492,
    send: async <T,>(request: unknown): Promise<T> => {
      const cmd = ((request as Record<string, unknown>).KernelBrowser as { command: { op: string; url?: string } }).command
      if (cmd.op === "start") {
        startCalls++
        if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        return { KernelBrowser: { result: { generation: 6, active_tab_id: null, tabs: [], dialogs: [] } } } as T
      }
      if (cmd.op === "state" || cmd.op === "state_wait") {
        if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        return { KernelBrowser: { result: { generation: 6, active_tab_id: null, tabs: [], dialogs: [] } } } as T
      }
      if (cmd.op === "open") {
        openUrls.push(cmd.url ?? "")
        if (keychainOpen) throw refused("browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
        return { KernelBrowser: { result: { generation: 6, tab_id: "t1", active_tab_id: "t1", tabs: [{ tab_id: "t1", url: cmd.url ?? "", title: "T", can_go_back: false, can_go_forward: false, active: true }] } } } as T
      }
      return { KernelBrowser: { result: { generation: 6, tabs: [] } } } as T
    },
  }
  const c = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/mac-close", machineName: () => "Studio Mac" })
  t.after(() => c.dispose())

  // 1. Browser hits Keychain on initial refresh/openHome() (op="start"), then person types /alpha while waiting.
  await c.refreshWindowAccess(true)
  await c.openHome()
  assert.equal(c.keychainWaiting, "Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
  const startsBeforeRetry = startCalls
  await c.navigate("https://closed.example/alpha")
  assert.equal(openUrls.length, 0, "typing an address while already in keychainWaiting must not send op=open")

  // 2. Wait for at least one retry cycle: retries must probe via op=start only, never op=open.
  await new Promise(resolve => setTimeout(resolve, 1700))
  assert.ok(startCalls > startsBeforeRetry, `expected retry probe via op=start, got startCalls=${startCalls} (before=${startsBeforeRetry})`)
  assert.equal(openUrls.length, 0, "keychain retry timer must probe via op=start, never op=open(url)")

  // 3. Person closes the Browser window, then Keychain is answered: /alpha must never open.
  c.dispose()
  keychainOpen = false
  await new Promise(resolve => setTimeout(resolve, 1700))
  assert.equal(openUrls.length, 0, "closing Browser while waiting must never open the typed URL after Keychain clears")
})

test("row 2647: BrowserPagePlaceholder keeps design-token horizontal padding so 390px keychain notice never touches edges", async () => {
  const { screenshotStyles } = await import("../styles/screenshot.js")
  const match = screenshotStyles.match(/\.kernel-browser-page-placeholder\s*\{[^}]*\}/)
  assert.ok(match, "expected .kernel-browser-page-placeholder rule in screenshotStyles")
  assert.match(match[0], /padding-inline:\s*var\(--ap-gap\)/, "placeholder must use design-token horizontal padding")
  assert.match(match[0], /text-align:\s*center/, "placeholder must center wrapped lines")
})
