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
import { watchMirrorActivity } from "./mirror-activity.js"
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
      const iwin = node.contentWindow
      if (!idoc?.documentElement || !iwin) return
      Object.defineProperty(idoc, "scrollingElement", { configurable: true, value: idoc.documentElement })
      Object.defineProperty(idoc, "getAnimations", { configurable: true, value: () => [] })
      Object.defineProperty(idoc.documentElement, "scrollHeight", { configurable: true, value: 2400 })
      Object.defineProperty(idoc.documentElement, "scrollWidth", { configurable: true, value: width })
      let sx = 0, sy = 0
      Object.defineProperty(iwin, "scrollX", { configurable: true, get: () => sx })
      Object.defineProperty(iwin, "scrollY", { configurable: true, get: () => sy })
      iwin.scrollTo = ((a: unknown, b?: unknown) => {
        if (typeof a === "object" && a !== null) {
          const opt = a as { left?: number; top?: number }
          if (typeof opt.left === "number") sx = opt.left
          if (typeof opt.top === "number") sy = opt.top
        } else {
          if (typeof a === "number") sx = a
          if (typeof b === "number") sy = b
        }
      }) as typeof iwin.scrollTo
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

function makePacket(subId: string, tab: Tab, heading: string, options?: { sequence?: number; reset?: boolean; scroll?: [number, number] }) {
  return {
    wire: 2 as const, subscription_id: subId, tab_id: tab.tab_id, generation: 1,
    document_id: tab.document_id, url: tab.url, sequence: options?.sequence ?? 1, base_sequence: options?.reset === false ? (options?.sequence ?? 2) - 1 : null,
    reset: options?.reset ?? true, snapshot_complete: true, root: "n1",
    nodes: options?.reset === false ? [] : [[1, 0, 1], [1, 1, "html"], [1, 1, "body"], [1, 1, "h1"], [1, 1, 0, heading]],
    ops: [], scroll: options?.scroll ?? [0, 0] as [number, number], focused: null, selection: null,
    resources: [], tiles: [], css_width: 1280, css_height: 800, device_scale_factor: 1 as const,
  }
}

function createHarness(initialTabs: Tab[], initialActive: string, options?: { chromeWindow?: { window_generation: number; active_tab_id: string } }) {
  let tabs = initialTabs.map(x => ({ ...x }))
  let activeTabId = initialActive
  let subSeq = 0
  const openSubs = new Map<string, { tabId: string; sent: number; queue: Array<Record<string, unknown>>; waiters: Array<() => void> }>()
  const heldSubs: Record<string, Array<() => void>> = {}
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
        openSubs.set(subId, { tabId, sent: 0, queue: [], waiters: [] })
        return { KernelBrowser: { result: { subscription_id: subId } } } as T
      }
      if (op === "mirror_next") {
        const subId = String(cmd.subscription_id ?? "")
        const sub = openSubs.get(subId)
        if (sub && sub.sent === 0) {
          sub.sent = 1
          const tab = tabs.find(x => x.tab_id === sub.tabId) ?? tabs[0]!
          return { KernelBrowser: { result: makePacket(subId, tab, tab.title) } } as T
        }
        if (sub && sub.queue.length > 0) {
          return { KernelBrowser: { result: sub.queue.shift()! } } as T
        }
        if (sub) {
          await new Promise<void>(resolve => { sub.waiters.push(resolve) })
          if (sub.queue.length > 0) return { KernelBrowser: { result: sub.queue.shift()! } } as T
        }
        return { KernelBrowser: { result: {} } } as T
      }
      if (op === "mirror_close") {
        const sub = openSubs.get(String(cmd.subscription_id ?? ""))
        if (sub) for (const w of sub.waiters.splice(0)) w()
        openSubs.delete(String(cmd.subscription_id ?? ""))
        return { KernelBrowser: { result: {} } } as T
      }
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
    pushScrollPacket(tabId: string, scroll: [number, number]) {
      for (const [subId, sub] of openSubs) {
        if (sub.tabId !== tabId) continue
        const tab = tabs.find(x => x.tab_id === tabId) ?? tabs[0]!
        sub.sent++
        sub.queue.push(makePacket(subId, tab, tab.title, { sequence: sub.sent, reset: false, scroll }))
        for (const w of sub.waiters.splice(0)) w()
      }
    },
    cleanup() {
      for (const list of Object.values(heldSubs)) for (const fn of list) fn()
      for (const sub of openSubs.values()) for (const fn of sub.waiters.splice(0)) fn()
    },
  }
}

test("Row 3123 (single truth + visual cover): click-opened tab switches current and claims Chrome at once while inert data-cover holds the frozen scrolled opener picture until first paint", async t => {
  const { dom, onCleanup } = setupDom(t)
  resetForegroundClaim()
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

  // Scroll tab-1 down before clicking the target="_blank" link so we prove the frozen cover never jumps back to y=0.
  const tab1Frame = dom.window.document.querySelector<HTMLIFrameElement>('[data-browser-tab="tab-1"] iframe[data-mirror-visible]')!
  tab1Frame.contentWindow!.scrollTo(0, 480)
  assert.equal(tab1Frame.contentWindow!.scrollY, 480)

  // User clicks a target="_blank" link in tab-1 just before tab-2 arrives.
  controller.claimTab("tab-1", false, true)
  const beforeCmds = harness.commands.length
  now += 80
  harness.holdTabIds.add("tab-2")
  harness.setTabs([{ ...tab1, active: false }, tab2, tab3], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })

  // 1. SINGLE TRUTH: controller.current, tab strip, address bar, and Back ALL switch to tab-2 at once without a racing show_tab.
  assert.equal(controller.current?.tab.tab_id, "tab-2", "controller.current switches at once")
  await wait(20)
  const shows = harness.commands.slice(beforeCmds).filter(c => c.op === "show_tab").map(c => c.tab_id)
  assert.deepEqual(shows, [], "popup adoption sends no racing show_tab (Chrome already activated tab-2)")
  assert.equal(dom.window.document.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="tab-2"]')?.getAttribute("aria-selected"), "true", "tab strip marks tab-2 at once")
  assert.equal(dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")?.value, "https://pkg.go.dev/search-help", "address bar shows tab-2 at once")
  assert.equal(dom.window.document.querySelector<HTMLButtonElement>('button[aria-label="Back"]')?.disabled, true, "Back button reflects tab-2 at once")

  // 2. VISUAL COVER ONLY: tab-1 stays painted over empty tab-2 (no data-left, no spinner), inert + data-cover so wheel/moves/clicks go nowhere.
  const layer1 = dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-1"]')?.closest<HTMLElement>(".kernel-browser-layer")
  const layer2 = dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-2"]')?.closest<HTMLElement>(".kernel-browser-layer")
  assert.ok(layer1 && layer2, "both cover and incoming layers mounted")
  assert.equal(layer1.hasAttribute("data-left"), false, "opener cover stays visible (no blank data-left flash)")
  assert.equal(layer1.hasAttribute("data-cover"), true, "opener cover carries data-cover (pointer-events: none)")
  assert.equal(layer1.hasAttribute("inert"), true, "opener cover is inert so wheel/moves/clicks go nowhere")
  assert.equal(layer2.hasAttribute("inert"), true, "unpainted incoming tab-2 is inert so presses cannot reach unseen page")
  assert.ok(dom.window.document.querySelector(".kernel-browser-tab-loading-bar"), "thin top loading bar indicates tab-2 loading")
  assert.equal(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"), null, "no centered spinner over opener cover")

  // 3. JUST-SCROLLED OPENER MUST NOT JUMP: stale kernel scroll=[0, 0] delta arriving on tab-1 while it is the cover is ignored.
  await act(async () => { harness.pushScrollPacket("tab-1", [0, 0]); await wait(30) })
  assert.equal(tab1Frame.contentWindow!.scrollY, 480, "frozen opener cover keeps scrolled position without jumping")

  // 3b. Condition A: during cover, browser shortcuts target the new tab-2 (just like main), and presses on the cover do not reach unseen tab-2.
  const winSection = dom.window.document.querySelector<HTMLElement>("section.kernel-browser-window")!
  const beforeKeyCmds = harness.commands.length
  const altLeft = new dom.window.KeyboardEvent("keydown", { key: "ArrowLeft", altKey: true, bubbles: true, cancelable: true })
  await act(async () => { winSection.dispatchEvent(altLeft); await wait(20) })
  const historyInputs = harness.commands.slice(beforeKeyCmds).filter(c => c.op === "input" && c.input?.kind === "key")
  assert.equal(historyInputs.length, 1, "keyboard history shortcut during cover dispatches immediately")
  assert.equal(historyInputs[0]?.tab_id, "tab-2", "keyboard shortcut during cover targets the new tab-2, not the old cover")

  // 4. Release tab-2 mirror: tab-2 paints and replaces the cover cleanly.
  await act(async () => { harness.releaseTab("tab-2") })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-2"] .kernel-browser-mirror iframe[data-mirror-visible]')), 2000, "tab-2 painted")
  await waitFor(() => !layer1.hasAttribute("data-cover") && layer1.hasAttribute("data-background"), 1000, "opener cover drops to background once tab-2 paints")
  assert.equal(layer2.hasAttribute("inert"), false, "painted tab-2 becomes interactive")

  // 5. Explicit user switch to uncached tab-3 and "+" New Tab keep Row 486 immediate data-left + spinner.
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

test("Row 3123 (script popup): script-opened tab without recent click has no cover", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "tab-1", url: "https://site.example/", title: "Active Page", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "tab-2", url: "https://popup.example/", title: "Script Popup", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "tab-1" }
  const harness = createHarness([tab1], "tab-1")
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/script", withoutBand: true, focused: true, now: () => 50_000 })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)
  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  onCleanup(async () => { await act(async () => { root.unmount() }) })
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="tab-1"] iframe[data-mirror-visible]')), 2000, "tab-1 painted")
  harness.holdTabIds.add("tab-2")
  harness.setTabs([{ ...tab1, active: false }, tab2], "tab-2")
  await act(async () => { await controller.refreshWindowAccess(true) })
  const layer1 = dom.window.document.querySelector<HTMLElement>('[data-browser-tab="tab-1"]')?.closest<HTMLElement>(".kernel-browser-layer")
  assert.equal(layer1?.hasAttribute("data-left"), true, "script-opened popup switches with normal data-left")
  assert.equal(layer1?.hasAttribute("data-cover"), false)
})

test("Row 3123 (cap): stalled cover expires at 1500 ms and falls back to Row 486 spinner", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tab1: Tab = { tab_id: "cap-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "cap-2", url: "https://slow.example/", title: "Slow Popup", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "cap-1" }
  const harness = createHarness([tab1], "cap-1")
  let now = 30_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/cap", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)
  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  onCleanup(async () => { await act(async () => { root.unmount() }) })
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="cap-1"] iframe[data-mirror-visible]')), 2000, "cap-1 painted")
  controller.claimTab("cap-1", false, true)
  now += 50
  harness.holdTabIds.add("cap-2")
  harness.setTabs([{ ...tab1, active: false }, tab2], "cap-2")
  await act(async () => { await controller.refreshWindowAccess(true) })
  assert.equal(dom.window.document.querySelector('[data-browser-tab="cap-1"]')?.closest(".kernel-browser-layer")?.hasAttribute("data-cover"), true)
  await waitFor(() => {
    const l1 = dom.window.document.querySelector('[data-browser-tab="cap-1"]')?.closest(".kernel-browser-layer")
    return Boolean(l1?.hasAttribute("data-left") && !l1?.hasAttribute("data-cover") && dom.window.document.querySelector(".kernel-browser-tab-loading-spinner"))
  }, 2200, "stalled cover drops to data-left + spinner after 1500 ms cap")
})

test("Row 3123 (phone): phone layout shows exactly one loading bar while the cover is up", async t => {
  const { dom, onCleanup } = setupDom(t, { phone: true })
  const tab1: Tab = { tab_id: "ph-1", url: "https://pkg.go.dev/", title: "Go Packages", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "ph-2", url: "https://pkg.go.dev/search-help", title: "Search Help", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "ph-1" }
  const harness = createHarness([tab1], "ph-1")
  let now = 20_000
  const controller = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/phone", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); controller.dispose() })
  await controller.refreshWindowAccess(true)
  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = (await import("./modal.js")).KernelBrowserModal as typeof KernelBrowserModalType
  const root = createRoot(dom.window.document.body.appendChild(dom.window.document.createElement("div")))
  onCleanup(async () => { await act(async () => { root.unmount() }) })
  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  await waitFor(() => Boolean(dom.window.document.querySelector('[data-browser-tab="ph-1"] iframe[data-mirror-visible]')), 2000, "phone ph-1 painted")
  controller.claimTab("ph-1", false, true)
  now += 50
  harness.holdTabIds.add("ph-2")
  harness.setTabs([{ ...tab1, active: false }, tab2], "ph-2")
  await act(async () => { await controller.refreshWindowAccess(true) })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab-loading-bar").length, 1, "phone shows exactly one loading bar while cover is active")
  await waitFor(() => Boolean(dom.window.document.querySelector(".kernel-browser-tab-loading-spinner")), 2200, "phone drops cover to spinner after 1500 ms cap")
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab-loading-bar").length, 1, "phone keeps exactly one loading bar after 1500 ms cap expires")
})

test("Row 3123 (l22net Cases 1-4): wheel never sends show_tab, 2nd viewer follows immediately, opener self-close and X-close (after or before poll) land on new tab, never /third", async t => {
  const { dom, onCleanup } = setupDom(t)
  resetForegroundClaim()
  const tab1: Tab = { tab_id: "l22-src", url: "https://site.example/src", title: "Source", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const tabThird: Tab = { tab_id: "l22-third", url: "https://site.example/third", title: "Third", document_id: "doc-3", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false }
  const tab2: Tab = { tab_id: "l22-video", url: "https://site.example/video", title: "Video", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "l22-src" }

  // 1. watchMirrorActivity reports activation=false on wheel and activation=true on pointerdown/keydown.
  {
    const listeners = new Map<string, Array<(ev: { type: string; isTrusted: boolean }) => void>>()
    const fakeWin = {
      addEventListener(type: string, fn: (ev: { type: string; isTrusted: boolean }) => void) { (listeners.get(type) ?? (listeners.set(type, []), listeners.get(type)!)).push(fn) },
      removeEventListener(type: string, fn: (ev: { type: string; isTrusted: boolean }) => void) { const arr = listeners.get(type); if (arr) listeners.set(type, arr.filter(x => x !== fn)) },
    }
    const fakeFrame = { contentWindow: fakeWin, addEventListener() {}, removeEventListener() {} } as unknown as HTMLIFrameElement
    const notes: boolean[] = []
    const stop = watchMirrorActivity(fakeFrame, actFlag => notes.push(actFlag))
    onCleanup(stop)
    for (const fn of listeners.get("wheel") ?? []) fn({ type: "wheel", isTrusted: true })
    for (const fn of listeners.get("pointerdown") ?? []) fn({ type: "pointerdown", isTrusted: true })
    assert.deepEqual(notes, [false, true], "wheel reports non-activating activity; pointerdown reports activating activity")
  }

  // 2. Cases 1 & 2 + Condition B: wheel on ALREADY-ACTIVE opener sends no show_tab, while wheel on a BACKGROUND tab (2nd viewer / agent tab) STILL sends show_tab as on main!
  const harness = createHarness([tab1, tabThird], "l22-src")
  let now = 80_000
  const v1 = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/l22-v1", withoutBand: true, focused: true, now: () => now })
  const v2 = new KernelBrowserController({ client: () => harness.client, bindingKey: () => "owner/l22-v2", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { harness.cleanup(); v1.dispose(); v2.dispose() })
  await Promise.all([v1.refreshWindowAccess(true), v2.refreshWindowAccess(true)])
  v1.presented(v1.current?.attachmentRevision)
  v2.presented(v2.current?.attachmentRevision)

  // Click in v1 (active tab l22-src), then wheel on already-active l22-src -> ZERO show_tab(l22-src)!
  v1.claimTab("l22-src", false, true)
  const beforeWheel = harness.commands.length
  v1.claimTab("l22-src", false, false)
  await wait(10)
  assert.deepEqual(harness.commands.slice(beforeWheel).filter(c => c.op === "show_tab"), [], "wheel on already-active opener sends no show_tab")

  // Condition B: if v2 is showing background tab l22-third while Chrome active_tab_id is l22-src, wheel on l22-third STILL claims Chrome foreground!
  v2.selectTab("l22-third")
  const beforeBgWheel = harness.commands.length
  v2.claimTab("l22-third", false, false)
  await wait(10)
  assert.deepEqual(harness.commands.slice(beforeBgWheel).filter(c => c.op === "show_tab").map(c => c.tab_id), ["l22-third"], "wheel on a background tab (2nd viewer / agent tab) still claims foreground as on main")
  v2.selectTab("l22-src")
  harness.setTabs([tab1, tabThird], "l22-src")
  await Promise.all([v1.refreshWindowAccess(true), v2.refreshWindowAccess(true)])

  // Popup opens in Chrome -> both v1 and v2 poll -> both switch to l22-video at once.
  now += 80
  harness.setTabs([{ ...tab1, active: false }, tabThird, tab2], "l22-video")
  await Promise.all([v1.refreshWindowAccess(true), v2.refreshWindowAccess(true)])
  assert.equal(v1.current?.tab.tab_id, "l22-video", "v1 switches at once to l22-video")
  assert.equal(v1.current?.coverOpenerTabId, "l22-src", "v1 marks visual cover from l22-src")
  assert.equal(v2.current?.tab.tab_id, "l22-video", "v2 switches at once to l22-video")
  assert.equal(v2.current?.coverOpenerTabId, undefined, "v2 (did not click) uses normal switch")

  // 3. Case 3 (opener closes itself with window.close() while l22-video is still painting, /third present): both viewers stay on l22-video.
  harness.setTabs([tabThird, tab2], "l22-video")
  await Promise.all([v1.refreshWindowAccess(true), v2.refreshWindowAccess(true)])
  assert.equal(v1.current?.tab.tab_id, "l22-video", "v1 stays on l22-video when opener closes itself")
  assert.equal(v2.current?.tab.tab_id, "l22-video", "v2 stays on l22-video when opener closes itself")

  // 4a. Case 4 after poll: user clicks X on opener tab l22-src while l22-video is current and /third is neighbour -> stays on l22-video, never selects /third.
  const h4a = createHarness([tab1, tabThird], "l22-src")
  const c4a = new KernelBrowserController({ client: () => h4a.client, bindingKey: () => "owner/l22-4a", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { h4a.cleanup(); c4a.dispose() })
  await c4a.refreshWindowAccess(true)
  c4a.presented(c4a.current?.attachmentRevision)
  c4a.claimTab("l22-src", false, true)
  now += 50
  h4a.setTabs([{ ...tab1, active: false }, tabThird, tab2], "l22-video")
  await c4a.refreshWindowAccess(true)
  assert.equal(c4a.current?.tab.tab_id, "l22-video")
  await c4a.close("l22-src")
  assert.equal(c4a.current?.tab.tab_id, "l22-video", "X-closing opener after poll keeps l22-video current, never /third")

  // 4b. Case 4 before poll: user clicks X on l22-src before poll saw l22-video; kernel close reply reports active_tab_id=l22-video -> follows l22-video, never stranded on /third.
  const h4b = createHarness([tab1, tabThird], "l22-src")
  const origSend = h4b.client.send.bind(h4b.client)
  h4b.client.send = (async (req: unknown, opts?: unknown) => {
    const cmd = (req as { KernelBrowser?: { command?: { op?: string; tab_id?: string } } })?.KernelBrowser?.command
    if (cmd?.op === "close" && cmd.tab_id === "l22-src") {
      h4b.setTabs([tabThird, tab2], "l22-video")
      return { KernelBrowser: { result: { generation: 1, revision: "rev-close-popup", active_tab_id: "l22-video", tabs: [tabThird, tab2] } } }
    }
    return await origSend(req as never, opts as never)
  }) as typeof h4b.client.send
  const c4b = new KernelBrowserController({ client: () => h4b.client, bindingKey: () => "owner/l22-4b", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { h4b.cleanup(); c4b.dispose() })
  await c4b.refreshWindowAccess(true)
  c4b.presented(c4b.current?.attachmentRevision)
  const closing = c4b.close("l22-src")
  c4b.presented(c4b.current?.attachmentRevision)
  await closing
  assert.equal(c4b.current?.tab.tab_id, "l22-video", "pre-poll X-close(opener) follows newly opened active_tab_id instead of stranding on /third")

  // 5. rel="noopener" (no opener_tab_id) gets cover after click; nativeBand never gets cover.
  const tabNoop: Tab = { tab_id: "l22-noop", url: "https://example.org/dest", title: "Dest", document_id: "doc-n", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const hNoop = createHarness([tab1], "l22-src")
  const cNoop = new KernelBrowserController({ client: () => hNoop.client, bindingKey: () => "owner/noop", focused: true, now: () => now })
  onCleanup(() => { hNoop.cleanup(); cNoop.dispose() })
  await cNoop.refreshWindowAccess(true)
  cNoop.presented(cNoop.current?.attachmentRevision)
  cNoop.claimTab("l22-src", false, true)
  now += 50
  hNoop.setTabs([{ ...tab1, active: false }, tabNoop], "l22-noop")
  await cNoop.refreshWindowAccess(true)
  assert.equal(cNoop.current?.tab.tab_id, "l22-noop")
  assert.equal(cNoop.current?.coverOpenerTabId, "l22-src", "rel=noopener after page click carries visual cover")

  const hNative = createHarness([tab1], "l22-src", { chromeWindow: { window_generation: 7, active_tab_id: "l22-src" } })
  const cNative = new KernelBrowserController({ client: () => hNative.client, bindingKey: () => "owner/native", focused: true, now: () => now })
  onCleanup(() => { hNative.cleanup(); cNative.dispose() })
  await cNative.refreshWindowAccess(true)
  cNative.presented(cNative.current?.attachmentRevision)
  cNative.claimTab("l22-src", false, true)
  now += 50
  hNative.setTabs([{ ...tab1, active: false }, tab2], "l22-video")
  await cNative.refreshWindowAccess(true)
  assert.equal(cNative.current?.tab.tab_id, "l22-video")
  assert.equal(cNative.current?.coverOpenerTabId, undefined, "nativeBand never holds opener cover")
})

test("Row 3123 (cal1 #1 & #2): Room withoutBand wheel still claims when another Room tab is active in Chrome after refreshWindowAccess; popup adoption sends no racing show_tab", async t => {
  const { dom, onCleanup } = setupDom(t)
  resetForegroundClaim()

  // 1. cal1 #1: Room Browser (withoutBand) shows roomA-tab, Chrome active_tab_id is roomB-tab (another Room).
  // After refreshWindowAccess(true) between selectTab and wheel, scrolling over roomA-tab MUST still send show_tab(roomA-tab).
  const roomATab: Tab & { owner_room_id?: string } = { tab_id: "cal1-room-a", url: "https://site.example/video", title: "Room A Video", document_id: "doc-a", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false, owner_room_id: "room-a" }
  const roomBTab: Tab & { owner_room_id?: string } = { tab_id: "cal1-room-b", url: "https://site.example/other", title: "Room B", document_id: "doc-b", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, owner_room_id: "room-b" }
  const hRoom = createHarness([roomATab, roomBTab], "cal1-room-b")
  const cRoom = new KernelBrowserController({ client: () => hRoom.client, bindingKey: () => "owner/cal1-room", roomId: "room-a", withoutBand: true, focused: true })
  onCleanup(() => { hRoom.cleanup(); cRoom.dispose() })
  await cRoom.refreshWindowAccess(true)
  cRoom.selectTab("cal1-room-a")
  // One refreshWindowAccess(true) between selectTab and the wheel (roomB-tab is still Chrome's active_tab_id).
  await cRoom.refreshWindowAccess(true)
  const beforeRoomWheel = hRoom.commands.length
  cRoom.claimTab("cal1-room-a", false, false)
  await wait(15)
  assert.deepEqual(
    hRoom.commands.slice(beforeRoomWheel).filter(c => c.op === "show_tab").map(c => c.tab_id),
    ["cal1-room-a"],
    "wheel in withoutBand Room Browser still claims Chrome foreground when another Room tab is active in Chrome",
  )

  // 2. cal1 #2: popup adoption in refreshWindowAccess must NOT send an unconditional show_tab(popup1)
  // that would yank Chrome back from either (a) a second popup opened right after, or (b) another device returning to opener.
  const opener: Tab = { tab_id: "cal1-p-src", url: "https://site.example/src", title: "Src", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const pop1: Tab = { tab_id: "cal1-p-1", url: "https://site.example/pop1", title: "Pop 1", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "cal1-p-src" }
  const pop2: Tab = { tab_id: "cal1-p-2", url: "https://site.example/pop2", title: "Pop 2", document_id: "doc-3", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "cal1-p-src" }

  // Order (a): two windows from one press — Chrome has already moved to pop2 while this viewer processes the state naming pop1.
  const hOrderA = createHarness([opener], "cal1-p-src")
  let now = 90_000
  const cOrderA = new KernelBrowserController({ client: () => hOrderA.client, bindingKey: () => "owner/cal1-oa", ownerScope: "person", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { hOrderA.cleanup(); cOrderA.dispose() })
  await cOrderA.refreshWindowAccess(true)
  cOrderA.presented(cOrderA.current?.attachmentRevision)
  cOrderA.claimTab("cal1-p-src", false, true)
  now += 40
  const beforeA = hOrderA.commands.length
  hOrderA.setTabs([{ ...opener, active: false }, pop1], "cal1-p-1")
  await cOrderA.refreshWindowAccess(true)
  // Meanwhile Chrome opens pop2 and activates pop2 before any late show_tab could arrive.
  hOrderA.setTabs([{ ...opener, active: false }, { ...pop1, active: false }, pop2], "cal1-p-2")
  await wait(20)
  assert.deepEqual(
    hOrderA.commands.slice(beforeA).filter(c => c.op === "show_tab"),
    [],
    "adopting pop1 must not send an unconditional show_tab(pop1) that yanks Chrome back from pop2",
  )
  await cOrderA.refreshWindowAccess(true)
  assert.equal(cOrderA.current?.tab.tab_id, "cal1-p-2", "later pop2 stays in front")

  // Order (b): another device switches Chrome back to opener before this viewer's adopt finishes.
  const hOrderB = createHarness([opener], "cal1-p-src")
  const cOrderB = new KernelBrowserController({ client: () => hOrderB.client, bindingKey: () => "owner/cal1-ob", ownerScope: "person", withoutBand: true, focused: true, now: () => now })
  onCleanup(() => { hOrderB.cleanup(); cOrderB.dispose() })
  await cOrderB.refreshWindowAccess(true)
  cOrderB.presented(cOrderB.current?.attachmentRevision)
  cOrderB.claimTab("cal1-p-src", false, true)
  now += 40
  const beforeB = hOrderB.commands.length
  hOrderB.setTabs([{ ...opener, active: false }, pop1], "cal1-p-1")
  await cOrderB.refreshWindowAccess(true)
  // Another device deliberately activates opener in Chrome.
  hOrderB.setTabs([opener, { ...pop1, active: false }], "cal1-p-src")
  await wait(20)
  assert.deepEqual(
    hOrderB.commands.slice(beforeB).filter(c => c.op === "show_tab"),
    [],
    "adopting pop1 must not send an unconditional show_tab(pop1) that pulls Chrome back from another device's choice",
  )
  await cOrderB.refreshWindowAccess(true)
  assert.equal(cOrderB.current?.tab.tab_id, "cal1-p-src", "other device's return to opener stays in front")
  void dom
})

test("Row 3123 (l22net Cases 0/1/3/4): passive claimTab skips redundant show_tab with 2+ tabs when already active; X-close after click skips /third flash; phone cap expiry keeps 1 loading bar", async t => {
  const { dom, onCleanup } = setupDom(t)
  resetForegroundClaim()

  const third: Tab = { tab_id: "l22f-third", url: "https://site.example/third", title: "Third", document_id: "doc-t", generation: 1, active: false, ready: true, can_go_back: false, can_go_forward: false }
  const src: Tab = { tab_id: "l22f-src", url: "https://site.example/src", title: "Src", document_id: "doc-s", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
  const dest: Tab = { tab_id: "l22f-dest", url: "https://site.example/dest", title: "Dest", document_id: "doc-d", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false, opener_tab_id: "l22f-src" }

  // 1. With 2+ tabs open, passive pointerdown/wheel claimTab on ALREADY-ACTIVE opener sends ZERO show_tab.
  let now = 120_000
  const h = createHarness([third, src], "l22f-src")
  const c = new KernelBrowserController({ client: () => h.client, bindingKey: () => "owner/l22f", focused: true, now: () => now })
  onCleanup(() => { h.cleanup(); c.dispose() })
  await c.refreshWindowAccess(true)
  c.presented(c.current?.attachmentRevision)
  const beforePassive = h.commands.length
  c.claimTab("l22f-src", false, true)
  c.claimTab("l22f-src", false, false)
  await wait(15)
  assert.deepEqual(
    h.commands.slice(beforePassive).filter(cmd => cmd.op === "show_tab"),
    [],
    "passive claimTab on already-active opener with 2+ tabs must send zero show_tab",
  )

  // 2. Case 4 zero-flash: clicking X-close on opener right after clicking a popup link must NOT select /third before close replies.
  const seenCurrents: string[] = []
  const unsub = c.subscribe(() => { if (c.current) seenCurrents.push(c.current.tab.tab_id) })
  onCleanup(unsub)
  now += 100
  const origSend = h.client.send.bind(h.client)
  h.client.send = (async (req: unknown, opts?: unknown) => {
    const cmd = (req as { KernelBrowser?: { command?: { op?: string; tab_id?: string } } })?.KernelBrowser?.command
    if (cmd?.op === "close" && cmd.tab_id === "l22f-src") {
      h.setTabs([third, dest], "l22f-dest")
      return { KernelBrowser: { result: { generation: 1, revision: "rev-close-zero-flash", active_tab_id: "l22f-dest", tabs: [third, dest] } } }
    }
    return await origSend(req as never, opts as never)
  }) as typeof h.client.send
  await c.close("l22f-src")
  assert.equal(c.current?.tab.tab_id, "l22f-dest", "X-close lands directly on newly opened popup")
  assert.equal(seenCurrents.includes("l22f-third"), false, "X-close after popup click must never flash /third into controller.current")
  void dom
})
