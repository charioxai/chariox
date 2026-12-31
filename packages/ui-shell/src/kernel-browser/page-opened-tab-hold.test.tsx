// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"
import { KernelBrowserController } from "./controller.js"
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

function setupDom(t: test.TestContext) {
  const width = 1280, height = 800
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
    matches: false,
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
    Event: dom.window.Event, CustomEvent: dom.window.CustomEvent,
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

test("Row 3123: page-opened new tab holds opener visible without Loading page flash, while explicit tab switch and + new tab keep Row 486 immediate leave", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "tab-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://pkg.go.dev/search-help", title: "Search Help", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }
  const tab3: Tab = { tab_id: "tab-3", url: "https://example.org/", title: "Existing Tab 3", document_id: "doc-3", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false }
  const tab4: Tab = { tab_id: "tab-4", url: "https://www.google.com/", title: "New Tab", document_id: "doc-4", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }

  let tabs: Tab[] = [tab1, tab3]
  let activeTabId = "tab-1"
  let subSeq = 0
  const openSubs = new Map<string, { tabId: string; sent: boolean }>()
  const heldSubs: Record<string, Array<() => void>> = {}
  const heldNext: Array<() => void> = []
  const holdTabIds = new Set<string>()

  const stateResult = () => ({
    state: "running",
    generation: 1,
    tabs: tabs.map(x => ({ ...x })),
    active_tab_id: activeTabId,
    groups: [],
    dialogs: [],
  })

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const cmd = request.KernelBrowser?.command ?? {}
      const op = String(cmd.op ?? "")
      if (op === "state" || op === "state_wait") {
        return { KernelBrowser: { result: stateResult() } } as T
      }
      if (op === "open") {
        tabs = tabs.map(x => ({ ...x, active: false })).concat(tab4)
        activeTabId = tab4.tab_id
        return { KernelBrowser: { result: { ...stateResult(), tab_id: tab4.tab_id } } } as T
      }
      if (op === "show_tab") {
        activeTabId = String(cmd.tab_id ?? activeTabId)
        tabs = tabs.map(x => ({ ...x, active: x.tab_id === activeTabId }))
        return { KernelBrowser: { result: stateResult() } } as T
      }
      if (op === "mirror_subscribe") {
        const tabId = String(cmd.tab_id ?? activeTabId)
        if (holdTabIds.has(tabId)) {
          await new Promise<void>(resolve => { (heldSubs[tabId] ??= []).push(resolve) })
        }
        const subId = `sub-${++subSeq}`
        openSubs.set(subId, { tabId, sent: false })
        return { KernelBrowser: { result: { subscription_id: subId } } } as T
      }
      if (op === "mirror_next") {
        const subId = String(cmd.subscription_id ?? "")
        const sub = openSubs.get(subId)
        if (sub && !sub.sent) {
          sub.sent = true
          const tab = tabs.find(x => x.tab_id === sub.tabId) ?? tab1
          return { KernelBrowser: { result: makePacket(subId, tab, tab.title) } } as T
        }
        await new Promise<void>(resolve => { heldNext.push(resolve) })
        return { KernelBrowser: { result: {} } } as T
      }
      if (op === "mirror_close") {
        openSubs.delete(String(cmd.subscription_id ?? ""))
        return { KernelBrowser: { result: {} } } as T
      }
      if (op === "resize") {
        return { KernelBrowser: { result: { width: cmd.width, height: cmd.height } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  } as unknown as UserAppKernelClient

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel", withoutBand: true, focused: true })
  onCleanup(() => {
    for (const list of Object.values(heldSubs)) for (const fn of list) fn()
    for (const fn of heldNext) fn()
    controller.dispose()
  })
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  // Keep tab-3 uncached (not prewarmed) until part 2 tests explicit switch to an uncached tab.
  holdTabIds.add("tab-3")
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-1"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "tab-1 painted")

  // 1. Page link opens brand-new tab-2 (target="_blank") while its mirror is still loading.
  holdTabIds.add("tab-2")
  tabs = [{ ...tab1, active: false }, tab2, tab3]
  activeTabId = "tab-2"
  await act(async () => { await controller.refreshWindowAccess(true) })

  const layer1DuringBlank = dom.window.document.querySelector('[data-browser-tab="tab-1"]')?.closest(".kernel-browser-layer")
  const layer2DuringBlank = dom.window.document.querySelector('[data-browser-tab="tab-2"]')?.closest(".kernel-browser-layer")
  assert.ok(layer1DuringBlank && layer2DuringBlank, "both opener and incoming layers are mounted")
  assert.equal(layer1DuringBlank.hasAttribute("data-left"), false, "opener tab stays visible (not hidden via data-left) while page-opened target=_blank tab loads")
  assert.equal(layer2DuringBlank.hasAttribute("data-incoming"), true, "page-opened tab builds behind opener")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-bar"), "thin top loading bar shows while target=_blank loads")
  assert.equal(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), null, "no centered spinner flashes over opener while target=_blank loads")

  // Release tab-2 mirror: it paints and takes over cleanly.
  holdTabIds.delete("tab-2")
  await act(async () => { for (const fn of (heldSubs["tab-2"] ?? []).splice(0)) fn() })
  await waitFor(() => {
    const l2 = dom.window.document.querySelector('[data-browser-tab="tab-2"]')?.closest(".kernel-browser-layer")
    return Boolean(l2 && !l2.hasAttribute("data-incoming") && dom.window.document.querySelector('[data-browser-tab="tab-2"] .kernel-browser-mirror iframe[data-mirror-visible]'))
  }, 2000, "tab-2 painted and promoted")

  // 2. Explicit user switch to already-known uncached tab-3 STILL preserves Row 486 (data-left + spinner immediately).
  const tab3Btn = dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-3"]')
  assert.ok(tab3Btn, "tab-3 button exists in strip")
  await act(async () => { tab3Btn.click() })

  const layer2OnSwitch = dom.window.document.querySelector('[data-browser-tab="tab-2"]')?.closest(".kernel-browser-layer")
  assert.ok(layer2OnSwitch?.hasAttribute("data-left"), "explicit user tab switch still sets data-left immediately (Row 486)")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), "explicit user tab switch still shows loading spinner (Row 486)")

  // Finish tab-3 paint so tab-3 is the shown tab.
  holdTabIds.delete("tab-3")
  await act(async () => { for (const fn of (heldSubs["tab-3"] ?? []).splice(0)) fn() })
  await waitFor(() => {
    const l3 = dom.window.document.querySelector('[data-browser-tab="tab-3"]')?.closest(".kernel-browser-layer")
    return Boolean(l3 && !l3.hasAttribute("data-incoming") && dom.window.document.querySelector('[data-browser-tab="tab-3"] .kernel-browser-mirror iframe[data-mirror-visible]'))
  }, 2000, "tab-3 painted and promoted")

  // 3. Explicit user "+" New Tab click opens brand-new tab-4 and MUST keep Row 486 immediate leave (never held as page-opened).
  holdTabIds.add("tab-4")
  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>(".kernel-browser-new-tab")
  assert.ok(newTabBtn, "new tab button exists")
  await act(async () => { newTabBtn.click(); await wait(30) })

  const layer3OnNewTab = dom.window.document.querySelector('[data-browser-tab="tab-3"]')?.closest(".kernel-browser-layer")
  assert.ok(layer3OnNewTab?.hasAttribute("data-left"), "explicit + new tab still sets data-left immediately (Row 486)")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), "explicit + new tab still shows loading spinner (Row 486)")

  // Finish tab-4 paint, then verify a stalled page-opened tab falls back to data-left + spinner after the hold cap.
  holdTabIds.delete("tab-4")
  await act(async () => { for (const fn of (heldSubs["tab-4"] ?? []).splice(0)) fn() })
  await waitFor(() => {
    const l4 = dom.window.document.querySelector('[data-browser-tab="tab-4"]')?.closest(".kernel-browser-layer")
    return Boolean(l4 && !l4.hasAttribute("data-incoming") && dom.window.document.querySelector('[data-browser-tab="tab-4"] .kernel-browser-mirror iframe[data-mirror-visible]'))
  }, 2000, "tab-4 painted and promoted")

  const tab5: Tab = { tab_id: "tab-5", url: "https://slow.example/", title: "Slow Popup", document_id: "doc-5", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-4" }
  holdTabIds.add("tab-5")
  tabs = tabs.map(x => ({ ...x, active: false })).concat(tab5)
  activeTabId = "tab-5"
  await act(async () => { await controller.refreshWindowAccess(true) })

  const layer4Immediate = dom.window.document.querySelector('[data-browser-tab="tab-4"]')?.closest(".kernel-browser-layer")
  assert.equal(layer4Immediate?.hasAttribute("data-left"), false, "opener initially stays visible for stalled page-opened tab")
  await waitFor(() => {
    const l4 = dom.window.document.querySelector('[data-browser-tab="tab-4"]')?.closest(".kernel-browser-layer")
    return Boolean(l4?.hasAttribute("data-left") && dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"))
  }, 2200, "stalled page-opened tab falls back to data-left + spinner after 1500ms cap")
})
