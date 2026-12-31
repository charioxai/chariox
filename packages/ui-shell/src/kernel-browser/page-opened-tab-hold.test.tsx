// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"
import { KernelBrowserController } from "./controller.js"
import { resetForegroundClaim } from "./foreground-claim.js"
import type { KernelBrowserModal as KernelBrowserModalType } from "./modal.js"

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))

async function waitFor(predicate: () => boolean, timeoutMs: number, label: string): Promise<void> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (predicate()) return
    await act(async () => { await wait(15) })
  }
  assert.ok(predicate(), `timed out waiting for: ${label}`)
}

function setupDom(t: test.TestContext, { phone = false } = {}) {
  const width = phone ? 390 : 1280, height = phone ? 844 : 800
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  for (const [side, size] of [["offsetWidth", width], ["offsetHeight", height]] as const) {
    Object.defineProperty(dom.window.HTMLElement.prototype, side, { configurable: true, value: size })
  }
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height, toJSON() { return this },
  }) as DOMRect
  dom.window.Element.prototype.scrollIntoView = () => {}
  if (typeof dom.window.HTMLElement.prototype.focus !== "function") dom.window.HTMLElement.prototype.focus = () => {}
  if (typeof dom.window.HTMLElement.prototype.blur !== "function") dom.window.HTMLElement.prototype.blur = () => {}
  const origAppend = dom.window.Element.prototype.append
  const origAppendChild = dom.window.Node.prototype.appendChild
  const hydrateIframe = (node: unknown) => {
    if (!(node instanceof dom.window.HTMLIFrameElement)) return
    const mark = () => {
      const idoc = node.contentDocument
      if (!idoc?.documentElement) return
      Object.defineProperty(idoc, "scrollingElement", { configurable: true, value: idoc.documentElement })
      Object.defineProperty(idoc, "getAnimations", { configurable: true, value: () => [] })
      Object.defineProperty(idoc.documentElement, "scrollHeight", { configurable: true, value: 1200 })
      Object.defineProperty(idoc.documentElement, "scrollWidth", { configurable: true, value: width })
    }
    mark()
    node.addEventListener("load", mark)
    setTimeout(() => { mark(); node.dispatchEvent(new dom.window.Event("load")) }, 0)
  }
  dom.window.Element.prototype.append = function (...nodes: Array<Node | string>) {
    origAppend.apply(this, nodes)
    for (const n of nodes) hydrateIframe(n)
  }
  dom.window.Node.prototype.appendChild = function <T extends Node>(node: T): T {
    const out = origAppendChild.call(this, node) as T
    hydrateIframe(node)
    return out
  }
  dom.window.requestAnimationFrame = ((cb: FrameRequestCallback) => setTimeout(() => cb(performance.now()), 0)) as unknown as typeof dom.window.requestAnimationFrame
  dom.window.cancelAnimationFrame = ((id: number) => clearTimeout(id)) as unknown as typeof dom.window.cancelAnimationFrame
  dom.window.matchMedia = ((query: string) => ({
    matches: phone && /max-width/.test(query),
    media: query,
    onchange: null,
    addListener() {},
    removeListener() {},
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return false },
  })) as unknown as typeof dom.window.matchMedia
  Object.defineProperty(dom.window, "innerWidth", { configurable: true, value: width })
  Object.defineProperty(dom.window, "innerHeight", { configurable: true, value: height })
  Object.defineProperty(dom.window, "devicePixelRatio", { configurable: true, value: 1 })
  const values: Record<string, unknown> = {
    window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement,
    HTMLInputElement: dom.window.HTMLInputElement, HTMLIFrameElement: dom.window.HTMLIFrameElement,
    HTMLCanvasElement: dom.window.HTMLCanvasElement, Element: dom.window.Element, Node: dom.window.Node,
    Event: dom.window.Event, CustomEvent: dom.window.CustomEvent, MouseEvent: dom.window.MouseEvent,
    PointerEvent: dom.window.MouseEvent, KeyboardEvent: dom.window.KeyboardEvent,
    requestAnimationFrame: dom.window.requestAnimationFrame,
    cancelAnimationFrame: dom.window.cancelAnimationFrame,
    matchMedia: dom.window.matchMedia,
    innerWidth: width, innerHeight: height, devicePixelRatio: 1,
    ResizeObserver: class {
      private cb: (entries: Array<{ contentRect: { width: number; height: number } }>) => void
      constructor(cb: (entries: Array<{ contentRect: { width: number; height: number } }>) => void) { this.cb = cb }
      observe() { this.cb([{ contentRect: { width, height } }]) }
      unobserve() {}
      disconnect() {}
    },
    IntersectionObserver: class {
      private cb: (entries: Array<{ isIntersecting: boolean; target: unknown }>) => void
      constructor(cb: (entries: Array<{ isIntersecting: boolean; target: unknown }>) => void) { this.cb = cb }
      observe(target: unknown) { this.cb([{ isIntersecting: true, target }]) }
      unobserve() {}
      disconnect() {}
    },
    MutationObserver: dom.window.MutationObserver,
    IS_REACT_ACT_ENVIRONMENT: true,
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

type Tab = {
  tab_id: string; url: string; title: string; document_id: string; generation: number
  active: boolean; ready: boolean; can_go_back: boolean; can_go_forward: boolean; opener_tab_id?: string
}

function makePacket(subId: string, tab: Tab, heading: string) {
  return {
    wire: 2 as const, subscription_id: subId, tab_id: tab.tab_id, generation: 1,
    document_id: tab.document_id, url: tab.url, sequence: 1, base_sequence: null,
    reset: true, snapshot_complete: true, root: "n1",
    nodes: [[1, 0, 1], [1, 1, "html"], [1, 1, "body"], [1, 1, "h1"], [1, 1, 0, heading]],
    ops: [], scroll: [0, 0] as [number, number], focused: null, selection: null,
    resources: [], tiles: [], css_width: 1280, css_height: 800, device_scale_factor: 1 as const,
  }
}

function createHarness(initialTabs: Tab[], initialActive: string, options?: { chromeWindow?: { window_generation: number; active_tab_id: string } }) {
  let tabs = initialTabs.map(x => ({ ...x }))
  let activeTabId = initialActive
  let subSeq = 0
  const openSubs = new Map<string, { tabId: string; sent: boolean }>()
  const heldSubs: Record<string, Array<() => void>> = {}
  const heldNext: Array<() => void> = []
  const holdTabIds = new Set<string>()
  const commands: Array<{ op: string; tab_id?: string; direction?: string; input?: Record<string, unknown> }> = []
  let openTab: Tab | null = null

  const stateResult = () => ({
    state: "running",
    generation: 1,
    tabs: tabs.map(x => ({ ...x })),
    active_tab_id: activeTabId,
    ...(options?.chromeWindow ? { chrome_window: { ...options.chromeWindow, active_tab_id: activeTabId } } : {}),
    groups: [],
    dialogs: [],
  })

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const cmd = request.KernelBrowser?.command ?? {}
      const op = String(cmd.op ?? "")
      commands.push({
        op,
        ...(typeof cmd.tab_id === "string" ? { tab_id: cmd.tab_id } : {}),
        ...(typeof cmd.direction === "string" ? { direction: cmd.direction } : {}),
        ...(cmd.input && typeof cmd.input === "object" ? { input: cmd.input as Record<string, unknown> } : {}),
      })
      if (op === "state" || op === "state_wait") return { KernelBrowser: { result: stateResult() } } as T
      if (op === "open" && openTab) {
        tabs = tabs.map(x => ({ ...x, active: false })).concat(openTab)
        activeTabId = openTab.tab_id
        return { KernelBrowser: { result: { ...stateResult(), tab_id: openTab.tab_id } } } as T
      }
      if (op === "show_tab") {
        activeTabId = String(cmd.tab_id ?? activeTabId)
        tabs = tabs.map(x => ({ ...x, active: x.tab_id === activeTabId }))
        return { KernelBrowser: { result: stateResult() } } as T
      }
      if (op === "close") {
        const closedId = String(cmd.tab_id ?? "")
        tabs = tabs.filter(x => x.tab_id !== closedId)
        if (activeTabId === closedId) activeTabId = tabs[0]?.tab_id ?? ""
        tabs = tabs.map(x => ({ ...x, active: x.tab_id === activeTabId }))
        return { KernelBrowser: { result: stateResult() } } as T
      }
      if (op === "mirror_subscribe") {
        const tabId = String(cmd.tab_id ?? activeTabId)
        if (holdTabIds.has(tabId)) await new Promise<void>(resolve => { (heldSubs[tabId] ??= []).push(resolve) })
        const subId = `sub-${++subSeq}`
        openSubs.set(subId, { tabId, sent: false })
        return { KernelBrowser: { result: { subscription_id: subId } } } as T
      }
      if (op === "mirror_next") {
        const subId = String(cmd.subscription_id ?? "")
        const sub = openSubs.get(subId)
        if (sub && !sub.sent) {
          sub.sent = true
          const tab = tabs.find(x => x.tab_id === sub.tabId) ?? tabs[0]!
          return { KernelBrowser: { result: makePacket(subId, tab, tab.title) } } as T
        }
        await new Promise<void>(resolve => { heldNext.push(resolve) })
        return { KernelBrowser: { result: {} } } as T
      }
      if (op === "mirror_close") { openSubs.delete(String(cmd.subscription_id ?? "")); return { KernelBrowser: { result: {} } } as T }
      if (op === "resize") return { KernelBrowser: { result: { width: cmd.width, height: cmd.height } } } as T
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  } as unknown as UserAppKernelClient

  return {
    client,
    commands,
    holdTabIds,
    setOpenTab(tab: Tab) { openTab = tab },
    setTabs(nextTabs: Tab[], nextActive: string) { tabs = nextTabs.map(x => ({ ...x })); activeTabId = nextActive },
    releaseTab(tabId: string) { holdTabIds.delete(tabId); for (const fn of (heldSubs[tabId] ?? []).splice(0)) fn() },
    cleanup() {
      for (const list of Object.values(heldSubs)) for (const fn of list) fn()
      for (const fn of heldNext) fn()
    },
  }
}

test("Row 3123 (1 & 2): one atomic switch keeps tab mark, address, Back, shortcuts, and live clicks on opener until clicked popup paints, never clicking through to unseen tab-2", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "tab-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: true, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://pkg.go.dev/search-help", title: "Search Help", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }
  const tab3: Tab = { tab_id: "tab-3", url: "https://example.org/", title: "Existing Tab 3", document_id: "doc-3", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false }
  const tab4: Tab = { tab_id: "tab-4", url: "https://www.google.com/", title: "New Tab", document_id: "doc-4", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }

  const harness = createHarness([tab1, tab3], "tab-1")
  harness.setOpenTab(tab4)
  harness.holdTabIds.add("tab-3")
  let now = 10_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/kernel", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-1"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "tab-1 painted")

  // Simulate user clicking a target="_blank" link in tab-1 just before tab-2 arrives.
  controller.claimTab("tab-1", false)
  now += 80
  harness.holdTabIds.add("tab-2")
  harness.setTabs([{ ...tab1, active: false }, tab2, tab3], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })

  // 1. ONE SWITCH: while tab-1 is what is shown, tab mark, address, Back, and live layer ALL still belong to tab-1.
  const layer1 = dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-1"]')?.closest<HTMLElement>(".kernel-browser-layer")
  const tab1Btn = dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-1"]')
  const tab2Btn = dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-2"]')
  const omnibox = dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")
  const backBtn = dom.window.document.querySelector<HTMLButtonElement>('button[aria-label="Back"]')
  assert.ok(layer1, "tab-1 layer mounted")
  assert.equal(layer1.hasAttribute("data-left"), false, "opener stays visible (no data-left flash)")
  assert.equal(layer1.hasAttribute("inert"), false, "opener layer stays live (not inert) while shown")
  assert.equal(tab1Btn?.getAttribute("aria-selected"), "true", "tab strip mark stays on tab-1 while tab-1 is shown")
  assert.equal(tab2Btn?.getAttribute("aria-selected"), "false", "tab-2 is not selected before the switch")
  assert.equal(omnibox?.value, "https://pkg.go.dev/", "address bar stays on tab-1 while tab-1 is shown")
  assert.equal(backBtn?.disabled, false, "Back button reflects tab-1 (can_go_back=true), not tab-2")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-bar"), "thin top loading bar indicates popup loading")
  assert.equal(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), null, "no centered spinner flashes over opener")

  // 2. Click on visible tab-1 during prewarm goes to tab-1 and NEVER clicks through onto tab-2 after promotion.
  const tab2Clicks: Event[] = []
  const tab1Frame = dom.window.document.querySelector<HTMLIFrameElement>('[data-browser-tab="tab-1"] iframe[data-mirror-visible]')!
  const tab1Heading = tab1Frame.contentDocument!.querySelector("h1")!
  let tab1Clicked = false
  tab1Heading.addEventListener("click", () => { tab1Clicked = true })
  tab1Heading.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, clientX: 50, clientY: 50 }))
  assert.equal(tab1Clicked, true, "click on visible opener reaches opener, not dropped on inert layer")

  // Release tab-2 mirror: everything switches to tab-2 in one atomic step with zero data-left flash.
  await act(async () => { harness.releaseTab("tab-2") })
  await waitFor(() => {
    const t2 = dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-2"]')
    return t2?.getAttribute("aria-selected") === "true" && Boolean(dom.window.document.querySelector('[data-browser-tab="tab-2"] .kernel-browser-mirror iframe[data-mirror-visible]'))
  }, 2000, "tab-2 promoted atomically after paint")

  const tab2Frame = dom.window.document.querySelector<HTMLIFrameElement>('[data-browser-tab="tab-2"] iframe[data-mirror-visible]')!
  tab2Frame.contentDocument?.addEventListener("click", ev => tab2Clicks.push(ev), true)
  await act(async () => { await wait(60) })
  assert.equal(tab2Clicks.length, 0, "no click made on tab-1 is ever replayed onto unseen tab-2")
  assert.equal(dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")?.value, "https://pkg.go.dev/search-help", "address bar switches with tab-2")
  assert.equal(dom.window.document.querySelector<HTMLButtonElement>('button[aria-label="Back"]')?.disabled, true, "Back button switches with tab-2")
  assert.equal(controller.current?.warming, undefined, "promoted popup clears warming flag")

  // Navigating the promoted popup tab afterwards must update the live BrowserPageSurface (never stuck on stale prewarm view).
  harness.setTabs([
    { ...tab1, active: false },
    { ...tab2, url: "https://pkg.go.dev/after-popup", document_id: "doc-2b", active: true },
    tab3,
  ], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })
  await waitFor(() => dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-2"]')?.dataset.browserUrl === "https://pkg.go.dev/after-popup", 1000, "promoted popup updates data-browser-url after navigation")
  assert.equal(dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-2"]')?.dataset.browserDocument, "doc-2b")

  // 3. Explicit user switch to uncached tab-3 and "+" New Tab keep Row 486 immediate data-left + spinner.
  const tab3Btn = dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-3"]')!
  await act(async () => { tab3Btn.click() })
  assert.ok(dom.window.document.querySelector('[data-browser-tab="tab-2"]')?.closest(".kernel-browser-layer")?.hasAttribute("data-left"), "explicit tab switch keeps Row 486 data-left")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), "explicit tab switch keeps Row 486 spinner")

  await act(async () => { harness.releaseTab("tab-3") })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-3"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "tab-3 painted")

  harness.holdTabIds.add("tab-4")
  await act(async () => { dom.window.document.querySelector<HTMLButtonElement>(".kernel-browser-new-tab")!.click(); await wait(30) })
  assert.ok(dom.window.document.querySelector('[data-browser-tab="tab-3"]')?.closest(".kernel-browser-layer")?.hasAttribute("data-left"), "explicit + new tab keeps Row 486 data-left")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), "explicit + new tab keeps Row 486 spinner")
})

test("Row 3123 (5): script-opened tab without a recent user click does not hold or freeze the current page", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "tab-1", url: "https://site.example/", title: "Active Page", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://popup.example/", title: "Script Popup", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }

  const harness = createHarness([tab1], "tab-1")
  let now = 50_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/kernel", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-1"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "tab-1 painted")

  // No click/key in tab-1: script opens tab-2 on a timer. tab-1 must NOT be frozen inert while still visible.
  harness.holdTabIds.add("tab-2")
  harness.setTabs([{ ...tab1, active: false }, tab2], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })

  const layer1 = dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-1"]')?.closest<HTMLElement>(".kernel-browser-layer")
  assert.equal(layer1?.hasAttribute("data-left"), true, "script-opened popup without click switches immediately instead of holding tab-1 frozen inert")
})

test("Row 3123 (cap): stalled clicked popup switches atomically to tab-2 after the 1500 ms cap", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "tab-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://slow.example/", title: "Slow Popup", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }

  const harness = createHarness([tab1], "tab-1")
  let now = 30_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/kernel", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-1"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "tab-1 painted")

  controller.claimTab("tab-1", false)
  now += 50
  harness.holdTabIds.add("tab-2")
  harness.setTabs([{ ...tab1, active: false }, tab2], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })

  assert.equal(dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-1"]')?.getAttribute("aria-selected"), "true", "tab-1 stays selected during prewarm")
  await waitFor(() => {
    const l1 = dom.window.document.querySelector('[data-browser-tab="tab-1"]')?.closest(".kernel-browser-layer")
    const t2 = dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-2"]')
    return Boolean(l1?.hasAttribute("data-left") && t2?.getAttribute("aria-selected") === "true" && dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"))
  }, 2200, "stalled clicked popup switches atomically after 1500 ms cap")
})

test("Row 3123 (4): phone layout shows at most one loading bar while a clicked popup prewarms", async t => {
  const { dom, onCleanup } = setupDom(t, { phone: true })
  const tab1: Tab = { tab_id: "tab-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://pkg.go.dev/search-help", title: "Search Help", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }

  const harness = createHarness([tab1], "tab-1")
  let now = 20_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/kernel", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-1"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "phone tab-1 painted")

  controller.claimTab("tab-1", false)
  now += 50
  harness.holdTabIds.add("tab-2")
  harness.setTabs([{ ...tab1, active: false }, tab2], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })

  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab-loading-bar").length, 1, "phone shows exactly one loading bar, never two")
})

test("Row 3123 (noopener, nativeBand, popupUnavailable, header click): covers modern target=_blank without opener_tab_id and exits safely", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "tab-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2Noopener: Tab = { tab_id: "tab-2", url: "https://example.org/dest", title: "Dest", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }

  // 1) rel="noopener" (no opener_tab_id) after page click prewarms atomically, and popupUnavailable releases immediately.
  const harness = createHarness([tab1], "tab-1")
  let now = 40_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/kernel", focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)
  controller.presented(controller.current?.attachmentRevision)

  // Header/omnibox claimShown() and scroll-only wheel activity (pageInput=false) must NOT arm popup prewarm.
  controller.claimShown()
  controller.claimTab("tab-1", false, false)
  now += 50
  harness.setTabs([{ ...tab1, active: false }, tab2Noopener], "tab-2")
  await controller.refreshWindowAccess(true)
  assert.equal(controller.current?.tab.tab_id, "tab-2", "header/wheel activity does not arm popup hold")
  assert.equal(controller.openingPopup, null)

  // Now back on tab-1 with a real page click -> rel="noopener" tab-3 holds cleanly until popupUnavailable.
  const tab3: Tab = { tab_id: "tab-3", url: "https://example.org/third", title: "Third", document_id: "doc-3", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  controller.selectTab("tab-1")
  controller.presented(controller.current?.attachmentRevision)
  controller.claimTab("tab-1", false)
  now += 50
  harness.setTabs([{ ...tab1, active: false }, { ...tab2Noopener, active: false }, tab3], "tab-3")
  await controller.refreshWindowAccess(true)
  assert.equal(controller.current?.tab.tab_id, "tab-1", "clicked rel=noopener tab prewarms behind opener")
  assert.equal((controller.openingPopup as Tab | null)?.tab_id, "tab-3")
  const prewarmRev = controller.retained.find(v => v.tab.tab_id === "tab-3")?.attachmentRevision
  assert.ok(prewarmRev !== undefined, "tab-3 is prewarming in retained")
  controller.popupUnavailable(prewarmRev)
  assert.equal(controller.current?.tab.tab_id, "tab-3", "popupUnavailable commits switch immediately")
  assert.equal(controller.openingPopup, null)

  // 2) nativeBand (chrome_window present) never holds popup prewarm (avoids windowFront click-through).
  const nativeHarness = createHarness([tab1], "tab-1", { chromeWindow: { window_generation: 7, active_tab_id: "tab-1" } })
  const nativeCtrl = new KernelBrowserController({ client: () => nativeHarness.client, bindingKey: () => "owner/native", focused: true, now: () => now })
  onCleanup(() => { nativeHarness.cleanup(); nativeCtrl.dispose() })
  await nativeCtrl.refreshWindowAccess(true)
  nativeCtrl.presented(nativeCtrl.current?.attachmentRevision)
  nativeCtrl.claimTab("tab-1", false)
  now += 50
  nativeHarness.setTabs([{ ...tab1, active: false }, { ...tab2Noopener, opener_tab_id: "tab-1" }], "tab-2")
  await nativeCtrl.refreshWindowAccess(true)
  assert.equal(nativeCtrl.current?.tab.tab_id, "tab-2", "nativeBand switches immediately without holding popup")
  assert.equal(nativeCtrl.openingPopup, null)
  void dom
})

test("Row 3123 (cal1 #1): wheel and key on opener during prewarm hold send no show_tab(opener) while keeping page activation", async t => {
  const { dom, onCleanup } = setupDom(t)
  resetForegroundClaim()
  const tab1: Tab = { tab_id: "cal1-opener", url: "https://site.example/one", title: "Opener", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "cal1-video", url: "https://site.example/video", title: "Video", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "cal1-opener" }
  const tab3: Tab = { tab_id: "cal1-second", url: "https://site.example/second", title: "Second", document_id: "doc-3", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "cal1-opener" }

  // Single-tab browser: initial click on cal1-opener sent no prior show_tab claim.
  const harness = createHarness([tab1], "cal1-opener")
  let now = 50_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/cal1-1", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)
  controller.presented(controller.current?.attachmentRevision)

  // Click link in cal1-opener -> cal1-video arrives and enters prewarm hold.
  controller.claimTab("cal1-opener", false, true)
  now += 50
  harness.setTabs([{ ...tab1, active: false }, tab2], "cal1-video")
  await controller.refreshWindowAccess(true)
  assert.equal(controller.current?.tab.tab_id, "cal1-opener")
  assert.equal((controller.openingPopup as Tab | null)?.tab_id, "cal1-video")

  // Passive wheel (pageInput=false) and key/press (pageInput=true) on opener during hold must send ZERO show_tab(cal1-opener).
  const beforeCmds = harness.commands.length
  now += 100
  controller.claimTab("cal1-opener", false, false)
  now += 100
  controller.claimTab("cal1-opener", false, true)
  await wait(20)
  const showsDuringHold = harness.commands.slice(beforeCmds).filter(c => c.op === "show_tab")
  assert.deepEqual(showsDuringHold, [], "wheel and key on opener during hold must not send show_tab(opener)")

  // Because lastPageActivation was still updated on the key/press above, a second click-opened tab still prewarms.
  now += 50
  harness.setTabs([{ ...tab1, active: false }, { ...tab2, active: false }, tab3], "cal1-second")
  await controller.refreshWindowAccess(true)
  assert.equal((controller.openingPopup as Tab | null)?.tab_id, "cal1-second", "lastPageActivation preserved during hold")
  void dom
})

test("Row 3123 (cal1 #2): opener gone or closed during prewarm hold switches to the pending popup instead of opener's opener, tabs[0], or neighbour", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab0: Tab = { tab_id: "tab-0", url: "https://site.example/root", title: "Root", document_id: "doc-0", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false }
  const tab1: Tab = { tab_id: "tab-1", url: "https://site.example/signin", title: "Sign-in", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-0" }
  const tabMid: Tab = { tab_id: "tab-mid", url: "https://site.example/mid", title: "Neighbour", document_id: "doc-mid", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://site.example/app", title: "App", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }

  // Case A: opener (tab-1, whose own opener is tab-0) closes itself during hold -> must land on tab-2, not tab-0.
  const hA = createHarness([tab0, tab1], "tab-1")
  let now = 60_000
  const cA = new KernelBrowserController({ client: () => hA.client, bindingKey: () => "owner/cal1-2a", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { hA.cleanup(); cA.dispose() })
  await cA.refreshWindowAccess(true)
  cA.presented(cA.current?.attachmentRevision)
  cA.claimTab("tab-1", false, true)
  now += 50
  hA.setTabs([tab0, { ...tab1, active: false }, tab2], "tab-2")
  await cA.refreshWindowAccess(true)
  assert.equal((cA.openingPopup as Tab | null)?.tab_id, "tab-2")
  // Now tab-1 closes itself while tab-2 is still active in Chrome.
  hA.setTabs([tab0, tab2], "tab-2")
  await cA.refreshWindowAccess(true)
  assert.equal(cA.current?.tab.tab_id, "tab-2", "opener with own opener gone during hold lands on pending popup, not tab-0")
  assert.equal(cA.openingPopup, null)

  // Case B: Room Browser with another tab before opener (no opener_tab_id on tab-1); opener closes itself -> lands on tab-2, not tab-mid.
  const tab1Plain: Tab = { ...tab1, opener_tab_id: undefined }
  const hB = createHarness([tabMid, tab1Plain], "tab-1")
  const cB = new KernelBrowserController({ client: () => hB.client, bindingKey: () => "owner/cal1-2b", roomId: "room-1", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { hB.cleanup(); cB.dispose() })
  const roomTabs = (list: Tab[]) => list.map(x => ({ ...x, owner_room_id: "room-1" })) as Tab[]
  hB.setTabs(roomTabs([tabMid, tab1Plain]), "tab-1")
  await cB.refreshWindowAccess(true)
  cB.presented(cB.current?.attachmentRevision)
  cB.claimTab("tab-1", false, true)
  now += 50
  hB.setTabs(roomTabs([tabMid, { ...tab1Plain, active: false }, tab2]), "tab-2")
  await cB.refreshWindowAccess(true)
  assert.equal((cB.openingPopup as Tab | null)?.tab_id, "tab-2")
  hB.setTabs(roomTabs([tabMid, tab2]), "tab-2")
  await cB.refreshWindowAccess(true)
  assert.equal(cB.current?.tab.tab_id, "tab-2", "Room Browser opener gone during hold lands on pending popup, not tabs[0]")
  assert.equal(cB.openingPopup, null)

  // Case C: user calls close() on opener while a neighbour tab sits between opener and pending popup -> lands on tab-2, not tab-mid.
  const hC = createHarness([tab1Plain, tabMid], "tab-1")
  const cC = new KernelBrowserController({ client: () => hC.client, bindingKey: () => "owner/cal1-2c", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { hC.cleanup(); cC.dispose() })
  await cC.refreshWindowAccess(true)
  cC.presented(cC.current?.attachmentRevision)
  cC.claimTab("tab-1", false, true)
  now += 50
  hC.setTabs([{ ...tab1Plain, active: false }, tabMid, tab2], "tab-2")
  await cC.refreshWindowAccess(true)
  assert.equal((cC.openingPopup as Tab | null)?.tab_id, "tab-2")
  const closePromise = cC.close("tab-1")
  // Mark tab-2 painted so waitPainted resolves immediately.
  cC.presented(cC.current?.attachmentRevision)
  await closePromise
  assert.equal(cC.current?.tab.tab_id, "tab-2", "close(opener) during hold switches to pending popup, not neighbour tab-mid")
  assert.equal(cC.openingPopup, null)
  void dom
})
