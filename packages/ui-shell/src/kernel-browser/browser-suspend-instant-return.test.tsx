// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"
import type { KernelId } from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { KernelBrowserController, type Tab } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"
import { startBrowserPage } from "./page-runtime.js"
import type { Watched } from "./watched.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import RoomBrowser from "../terminal-os/room-browser.js"
import { ScreenBlankedContext, ScreenLockedContext } from "../terminal-os/screen-lock-context.js"
import { browserStyles } from "../styles/screenshot.js"

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))

async function waitFor(predicate: () => boolean, timeoutMs = 1500, label = "condition"): Promise<void> {
  const deadline = performance.now() + timeoutMs
  while (performance.now() < deadline) {
    if (predicate()) return
    await act(async () => { await wait(15) })
  }
  assert.ok(predicate(), `timed out waiting for ${label}`)
}

function setupPhoneDom(width = 390, height = 844) {
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", {
    pretendToBeVisual: true,
    url: "https://chariox.test/",
  })
  // The product's own rules: a tab behind the shown one is hidden by its style, and only a tab that is seen gets a stream.
  const style = dom.window.document.createElement("style")
  style.textContent = browserStyles
  dom.window.document.head.appendChild(style)
  const origRect = dom.window.HTMLElement.prototype.getBoundingClientRect
  for (const [side, size] of [["offsetWidth", width], ["offsetHeight", height]] as const) Object.defineProperty(dom.window.HTMLElement.prototype, side, { configurable: true, value: size })
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: width, bottom: height,
    width, height,
    toJSON() { return this },
  }) as DOMRect
  dom.window.Element.prototype.scrollIntoView = () => {}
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
    matches: /max-width/.test(query),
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
  Object.defineProperty(dom.window, "devicePixelRatio", { configurable: true, value: 2 })

  const restore = new Map<string, PropertyDescriptor | undefined>()
  for (const [key, value] of Object.entries({
    window: dom.window,
    document: dom.window.document,
    Element: dom.window.Element,
    HTMLElement: dom.window.HTMLElement,
    HTMLIFrameElement: dom.window.HTMLIFrameElement,
    Node: dom.window.Node,
    CustomEvent: dom.window.CustomEvent,
    Event: dom.window.Event,
    MutationObserver: dom.window.MutationObserver,
    requestAnimationFrame: dom.window.requestAnimationFrame,
    cancelAnimationFrame: dom.window.cancelAnimationFrame,
    matchMedia: dom.window.matchMedia,
    innerWidth: width,
    innerHeight: height,
    devicePixelRatio: 2,
    IS_REACT_ACT_ENVIRONMENT: true,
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
  })) {
    restore.set(key, Object.getOwnPropertyDescriptor(globalThis, key))
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  }
  const cleanup = () => {
    dom.window.HTMLElement.prototype.getBoundingClientRect = origRect
    dom.window.Element.prototype.append = origAppend
    dom.window.Node.prototype.appendChild = origAppendChild
    for (const [key, desc] of restore) {
      if (desc) Object.defineProperty(globalThis, key, desc)
      else delete (globalThis as Record<string, unknown>)[key]
    }
    dom.window.close()
  }
  return { dom, cleanup }
}

function makeMirrorPacket(subId: string, tab: Tab, heading: string, sequence = 1) {
  return {
    wire: 2 as const,
    subscription_id: subId,
    tab_id: tab.tab_id,
    generation: 1,
    document_id: tab.document_id ?? `doc-${tab.tab_id}`,
    url: tab.url,
    sequence,
    base_sequence: null,
    reset: true,
    snapshot_complete: true,
    root: "n1",
    nodes: [
      [1, 0, 1],
      [1, 1, "html"],
      [1, 1, "body"],
      [1, 1, "h1"],
      [1, 1, 0, heading],
    ],
    ops: [],
    scroll: [0, 0] as [number, number],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 390,
    css_height: 844,
    device_scale_factor: 2 as const,
  }
}

function makeFakeKernel(initialTabs: Tab[], headings: Record<string, string>, initialActive: string) {
  let tabs = initialTabs.map(t => ({ ...t }))
  let activeTabId: string | null = initialActive
  let subSeq = 0
  const ops: Array<{ op: string; tab_id?: string; subscription_id?: string }> = []
  const openSubs = new Map<string, { tabId: string; sentInitial: boolean }>()
  const pendingNext: Array<() => void> = []
  let holdSubscribe = false
  const heldSubscribes: Array<() => void> = []

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const cmd = request.KernelBrowser?.command ?? {}
      const op = String(cmd.op ?? "unknown")
      ops.push({
        op,
        ...(typeof cmd.tab_id === "string" ? { tab_id: cmd.tab_id } : {}),
        ...(typeof cmd.subscription_id === "string" ? { subscription_id: cmd.subscription_id } : {}),
      })
      if (op === "state" || op === "state_wait") {
        return {
          KernelBrowser: {
            result: {
              state: "running",
              generation: 1,
              tabs: tabs.map(t => ({ ...t })),
              active_tab_id: activeTabId,
              groups: [],
              dialogs: [],
            },
          },
        } as T
      }
      if (op === "mirror_subscribe") {
        if (holdSubscribe) {
          await new Promise<void>(resolve => { heldSubscribes.push(resolve) })
        }
        const subId = `sub-${++subSeq}`
        const tabId = String(cmd.tab_id ?? activeTabId ?? "")
        openSubs.set(subId, { tabId, sentInitial: false })
        return { KernelBrowser: { result: { subscription_id: subId } } } as T
      }
      if (op === "mirror_next") {
        const subId = String(cmd.subscription_id ?? "")
        const sub = openSubs.get(subId)
        if (sub && !sub.sentInitial) {
          sub.sentInitial = true
          const tab = tabs.find(t => t.tab_id === sub.tabId) ?? tabs[0]!
          return {
            KernelBrowser: {
              result: makeMirrorPacket(subId, tab, headings[tab.tab_id] ?? tab.title, 1),
            },
          } as T
        }
        await new Promise<void>(resolve => { pendingNext.push(resolve) })
        return { KernelBrowser: { result: {} } } as T
      }
      if (op === "mirror_close") {
        const subId = String(cmd.subscription_id ?? "")
        openSubs.delete(subId)
        return { KernelBrowser: { result: {} } } as T
      }
      if (op === "resize") {
        return { KernelBrowser: { result: { width: cmd.width, height: cmd.height } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  } as unknown as UserAppKernelClient

  return {
    client,
    ops,
    openSubs,
    setHoldSubscribe(next: boolean) { holdSubscribe = next },
    releaseSubscribes() { for (const fn of heldSubscribes.splice(0)) fn() },
    setTabs(nextTabs: Tab[], nextActive: string | null) {
      tabs = nextTabs.map(t => ({ ...t }))
      activeTabId = nextActive
    },
    setHeading(tabId: string, text: string) { headings[tabId] = text },
    closeAllPending() {
      for (const fn of heldSubscribes.splice(0)) fn()
      for (const fn of pendingNext.splice(0)) fn()
    },
  }
}

function visibleMirrorIframe(doc: Document): HTMLIFrameElement | null {
  const layers = Array.from(doc.querySelectorAll<HTMLElement>(".kernel-browser-layer"))
  for (const layer of layers) {
    if (layer.hasAttribute("data-background") || layer.hasAttribute("data-left") || layer.hasAttribute("inert")) continue
    const frame = layer.querySelector<HTMLIFrameElement>(".kernel-browser-mirror iframe[data-mirror-visible]")
    if (frame) return frame
  }
  return null
}

test("Row 2253 / 2285: phone Browser suspends its streams immediately, keeps its painted pages hidden, and returns in <500ms with one copy: the shown tab's", async () => {
  const env = setupPhoneDom(390, 844)
  const tab1: Tab = { tab_id: "t1", document_id: "doc-wiki-1", url: "https://en.wikipedia.org/wiki/OnePlus_6", title: "OnePlus 6" }
  const tab2: Tab = { tab_id: "t2", document_id: "doc-news-2", url: "https://news.example/", title: "News" }
  const kernel = makeFakeKernel([tab1, tab2], { t1: "Wikipedia Article", t2: "News Front Page" }, "t1")
  const controller = new KernelBrowserController({
    client: () => kernel.client,
    bindingKey: () => "phone",
    withoutBand: true,
    focused: true,
  })
  const root = createRoot(env.dom.window.document.getElementById("root")!)

  const renderModal = async (suspendSurfaces: boolean) => {
    await act(async () => {
      root.render(<KernelBrowserModal controller={controller} open embedded suspendSurfaces={suspendSurfaces} />)
    })
  }

  try {
    await renderModal(false)
    await waitFor(() => {
      const frame = visibleMirrorIframe(env.dom.window.document)
      return Boolean(frame?.contentDocument?.body?.textContent?.includes("Wikipedia Article"))
    }, 2000, "initial Wikipedia mirror paint")

    // Visit tab 2 then return to tab 1 so tab 2 is retained in background.
    await act(async () => { controller.selectTab("t2") })
    await waitFor(() => {
      const frame = visibleMirrorIframe(env.dom.window.document)
      return Boolean(frame?.contentDocument?.body?.textContent?.includes("News Front Page"))
    }, 2000, "tab 2 paint")
    await act(async () => { controller.selectTab("t1") })
    await waitFor(() => {
      const frame = visibleMirrorIframe(env.dom.window.document)
      return Boolean(frame?.contentDocument?.body?.textContent?.includes("Wikipedia Article"))
    }, 2000, "back to tab 1 paint")
    assert.equal(env.dom.window.document.querySelectorAll(".kernel-browser-layer").length, 2, "two layers (front + retained) before suspend")

    const closeBefore = kernel.ops.filter(e => e.op === "mirror_close").length
    const resizeBefore = kernel.ops.filter(e => e.op === "resize").length

    // Leave Browser on phone (or screen blanks/locks) -> suspendSurfaces = true.
    await renderModal(true)
    await waitFor(
      () => kernel.ops.filter(e => e.op === "mirror_close").length > closeBefore && kernel.openSubs.size === 0,
      300,
      "immediate mirror_close on suspend (not after 60s)",
    )

    // Every painted page stays mounted (hidden & inert) without a stream.
    const layersSuspended = env.dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-layer")
    assert.deepEqual(
      [...layersSuspended].map(layer => layer.querySelector<HTMLElement>(".kernel-browser-page-surface")?.getAttribute("data-browser-tab")).sort(),
      ["t1", "t2"],
      "the shown tab's page and the painted page behind it are kept",
    )
    for (const layer of layersSuspended) {
      assert.equal(layer.getAttribute("data-background"), "true", "kept page is hidden while suspended")
      assert.equal(layer.hasAttribute("inert"), true, "kept page is inert while suspended")
    }

    // At rest while suspended: zero mirror/state/resize traffic.
    const opsAtRest = kernel.ops.length
    await act(async () => { await wait(200) })
    assert.equal(kernel.ops.length, opsAtRest, "zero kernel RPC traffic while suspended")

    // Hold the fresh mirror_subscribe pending to simulate a slow 6s Wikipedia copy on return.
    kernel.setHoldSubscribe(true)
    const subscribesBefore = kernel.ops.filter(e => e.op === "mirror_subscribe").length
    const t0 = performance.now()
    await renderModal(false)
    const frameOnReturn = visibleMirrorIframe(env.dom.window.document)
    const elapsedMs = performance.now() - t0

    assert.ok(frameOnReturn, "painted page must be visible immediately on return before fresh mirror finishes")
    assert.match(frameOnReturn.contentDocument?.body?.textContent ?? "", /Wikipedia Article/)
    assert.ok(elapsedMs < 500, `expected return paint < 500ms, got ${elapsedMs.toFixed(1)}ms`)

    // Fresh copy subscribes in the background; no redundant resize RPC for the same phone viewport.
    await waitFor(
      () => kernel.ops.filter(e => e.op === "mirror_subscribe").length >= 3,
      500,
      "background mirror_subscribe on return",
    )
    assert.equal(
      kernel.ops.filter(e => e.op === "resize").length,
      resizeBefore,
      "must not send redundant resize RPCs when returning to the same viewport",
    )

    // Release fresh copy -> swaps cleanly behind the scenes.
    kernel.setHeading("t1", "Wikipedia Article Updated")
    kernel.setHoldSubscribe(false)
    kernel.releaseSubscribes()
    await waitFor(() => {
      const frame = visibleMirrorIframe(env.dom.window.document)
      return Boolean(frame?.contentDocument?.body?.textContent?.includes("Wikipedia Article Updated"))
    }, 2000, "fresh mirror handover after return")

    // Row 2285: nobody sees tab 2, so its page is not copied again; it is still there, painted, for the tab overview and a switch.
    await act(async () => { await wait(300) })
    assert.deepEqual(
      kernel.ops.filter(e => e.op === "mirror_subscribe").slice(subscribesBefore).map(e => e.tab_id),
      ["t1"],
      "coming back copies the shown tab only",
    )
    kernel.setHoldSubscribe(true)
    await act(async () => { controller.selectTab("t2") })
    assert.match(visibleMirrorIframe(env.dom.window.document)?.contentDocument?.body?.textContent ?? "", /News Front Page/, "a kept tab shows its page at once")
  } finally {
    kernel.closeAllPending()
    await act(async () => { root.unmount() })
    await controller.closePages()
    env.cleanup()
  }
})

test("Row 2253: never shows stale page if tab navigated or switched while suspended", async () => {
  const env = setupPhoneDom(390, 844)
  const tab1: Tab = { tab_id: "t1", document_id: "doc-A", url: "https://en.wikipedia.org/wiki/A", title: "Page A" }
  const tab2: Tab = { tab_id: "t2", document_id: "doc-2", url: "https://other.example/", title: "Tab 2" }
  const kernel = makeFakeKernel([tab1, tab2], { t1: "Old Page A", t2: "Tab Two" }, "t1")
  const controller = new KernelBrowserController({
    client: () => kernel.client,
    bindingKey: () => "phone",
    withoutBand: true,
    focused: true,
  })
  const root = createRoot(env.dom.window.document.getElementById("root")!)

  const renderModal = async (suspendSurfaces: boolean) => {
    await act(async () => {
      root.render(<KernelBrowserModal controller={controller} open embedded suspendSurfaces={suspendSurfaces} />)
    })
  }

  try {
    await renderModal(false)
    await waitFor(() => Boolean(visibleMirrorIframe(env.dom.window.document)?.contentDocument?.body?.textContent?.includes("Old Page A")), 2000, "Page A paint")

    // 1. Suspend, then the page in t1 navigates to doc-B on the kernel.
    await renderModal(true)
    await waitFor(() => kernel.openSubs.size === 0, 300, "mirror closed on suspend")
    const tab1Navigated: Tab = { tab_id: "t1", document_id: "doc-B", url: "https://example.com/B", title: "Page B" }
    kernel.setTabs([tab1Navigated, tab2], "t1")
    kernel.setHeading("t1", "New Page B")
    kernel.setHoldSubscribe(true)

    await renderModal(false)
    // Once controller state reports doc-B, the stale doc-A frame must be discarded immediately (never left on screen while doc-B copies).
    await waitFor(() => {
      const frame = visibleMirrorIframe(env.dom.window.document)
      return !frame || !frame.contentDocument?.body?.textContent?.includes("Old Page A")
    }, 1000, "stale Page A discarded when doc-B reported")

    kernel.setHoldSubscribe(false)
    kernel.releaseSubscribes()
    await waitFor(() => Boolean(visibleMirrorIframe(env.dom.window.document)?.contentDocument?.body?.textContent?.includes("New Page B")), 2000, "Page B paint")

    // 2. Suspend, then another tab (t2) is selected -> t1 must never be shown on return.
    await renderModal(true)
    await waitFor(() => kernel.openSubs.size === 0, 300, "mirror closed before tab switch")
    kernel.setHoldSubscribe(true)
    await act(async () => { controller.selectTab("t2") })
    assert.equal(env.dom.window.document.querySelectorAll(".kernel-browser-layer").length, 0, "old tab layer dropped when another tab selected while suspended")

    await renderModal(false)
    const shownDuringSwitch = visibleMirrorIframe(env.dom.window.document)
    assert.equal(shownDuringSwitch?.contentDocument?.body?.textContent?.includes("New Page B") ?? false, false, "old tab page must never show after switching tabs")

    kernel.setHoldSubscribe(false)
    kernel.releaseSubscribes()
    await waitFor(() => Boolean(visibleMirrorIframe(env.dom.window.document)?.contentDocument?.body?.textContent?.includes("Tab Two")), 2000, "Tab Two paint")
  } finally {
    kernel.closeAllPending()
    await act(async () => { root.unmount() })
    await controller.closePages()
    env.cleanup()
  }
})

test("Row 2253: switching to another Room or signing out never shows the previous Room's suspended page", async () => {
  const env = setupPhoneDom(390, 844)
  const roomATab: Tab = { tab_id: "t-shared-id", document_id: "doc-room-a", url: "https://room-a.example/", title: "Room A" }
  const roomBTab: Tab = { tab_id: "t-shared-id", document_id: "doc-room-b", url: "https://room-b.example/", title: "Room B" }
  const kernelA = makeFakeKernel([roomATab], { "t-shared-id": "Room A Private Page" }, "t-shared-id")
  const kernelB = makeFakeKernel([roomBTab], { "t-shared-id": "Room B Fresh Page" }, "t-shared-id")
  let currentKernel = kernelA

  const host: RoomBrowserHost = {
    open: () => ({
      client: Promise.resolve(currentKernel.client as never),
      close: async () => {},
      onDisconnect: () => () => {},
    }),
  } as unknown as RoomBrowserHost

  const root = createRoot(env.dom.window.document.getElementById("root")!)
  const renderRoom = async (roomId: string | null, visible: boolean) => {
    await act(async () => {
      root.render(
        <ScreenLockedContext.Provider value={false}>
          <ScreenBlankedContext.Provider value={false}>
            {roomId ? (
              <RoomBrowser
                host={host}
                kernelId={"k-phone" as KernelId}
                roomId={roomId}
                name="Browser"
                agents={[]}
                focused={visible}
                visible={visible}
                suspendWhenHidden={true}
              />
            ) : null}
          </ScreenBlankedContext.Provider>
        </ScreenLockedContext.Provider>,
      )
    })
  }

  try {
    await renderRoom("room-a", true)
    await waitFor(() => Boolean(visibleMirrorIframe(env.dom.window.document)?.contentDocument?.body?.textContent?.includes("Room A Private Page")), 2000, "Room A paint")

    // Hide Room A (suspended), then switch to Room B with Room B's subscribe held pending.
    await renderRoom("room-a", false)
    await waitFor(() => kernelA.openSubs.size === 0, 300, "Room A stream closed on suspend")
    currentKernel = kernelB
    kernelB.setHoldSubscribe(true)
    await renderRoom("room-b", true)
    await act(async () => { await wait(50) })

    const allIframes = Array.from(env.dom.window.document.querySelectorAll("iframe"))
    assert.equal(
      allIframes.some(f => f.contentDocument?.body?.textContent?.includes("Room A Private Page")),
      false,
      "Room A's page must never be present or visible in Room B",
    )

    kernelB.setHoldSubscribe(false)
    kernelB.releaseSubscribes()
    await waitFor(() => Boolean(visibleMirrorIframe(env.dom.window.document)?.contentDocument?.body?.textContent?.includes("Room B Fresh Page")), 2000, "Room B paint")

    // Sign-out unmounts RoomBrowser -> zero iframes or open streams remain.
    await renderRoom(null, false)
    assert.equal(env.dom.window.document.querySelectorAll("iframe").length, 0, "sign-out removes all mounted page iframes")
  } finally {
    kernelA.closeAllPending()
    kernelB.closeAllPending()
    await act(async () => { root.unmount() })
    env.cleanup()
  }
})

test("Row 2253: video fallback releases display immediately on hideGraceMs=0 and keeps canvas at rest until watched", async t => {
  let currentWatched = true
  const listeners = new Set<(value: boolean) => void>()
  const watched: Watched & { set(next: boolean): void } = {
    get value() { return currentWatched },
    subscribe(fn) { listeners.add(fn); return () => { listeners.delete(fn) } },
    set(next) {
      if (currentWatched === next) return
      currentWatched = next
      for (const fn of [...listeners]) fn(next)
    },
  }
  const doc = {
    activeElement: null,
    visibilityState: "visible",
    hidden: false,
    addEventListener() {},
    removeEventListener() {},
    defaultView: { addEventListener() {}, removeEventListener() {} },
  }
  const container = {
    style: {},
    inert: false,
    ownerDocument: doc,
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return true },
    getBoundingClientRect() { return { width: 390, height: 844, x: 0, y: 0, left: 0, top: 0, right: 390, bottom: 844 } },
  } as unknown as HTMLElement
  const canvas = { hidden: true, ownerDocument: doc, width: 390, height: 844 } as unknown as HTMLCanvasElement

  let displayOpens = 0
  let displayCloses = 0
  let preserveOnClose: boolean | undefined
  let nextCalls = 0
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 480, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-vid", generation: 1, device_scale_factor: 1 },
    container,
    canvas,
    watched,
    hideGraceMs: () => (currentWatched ? 60_000 : 0),
    onMode() {},
    onError() {},
    onMirror() {},
  }, {
    display: async () => {
      displayOpens++
      let closed = false
      let wakeNext: (() => void) | undefined
      return {
        documentId: "doc-vid",
        viewport: { width: 390, height: 844 },
        async next() {
          nextCalls++
          if (closed) throw Error("closed")
          if (nextCalls === 1) return true
          await new Promise<void>(resolve => { wakeNext = resolve })
          if (closed) throw Error("closed")
          return false
        },
        async input() { return {} },
        async close(opts?: { preserveFrame?: boolean }) {
          if (closed) return
          closed = true
          displayCloses++
          preserveOnClose = opts?.preserveFrame
          wakeNext?.()
        },
      }
    },
    preloadDisplay: () => {},
  })
  t.after(async () => { await page.close() })

  await wait(40)
  assert.equal(displayOpens, 1, "video display opened while watched")
  assert.equal(canvas.hidden, false, "video canvas painted")

  // Suspend -> display closes immediately with preserveFrame=true and stops polling.
  watched.set(false)
  await wait(50)
  assert.equal(displayCloses, 1, "video display closed immediately when suspended")
  assert.equal(preserveOnClose, true, "last painted video frame preserved on suspend")
  const callsAtRest = nextCalls
  await wait(120)
  assert.equal(nextCalls, callsAtRest, "zero display.next() activity while suspended")
  assert.equal(displayOpens, 1, "no re-subscribe while suspended")

  // Resume -> display opens again cleanly.
  watched.set(true)
  await wait(60)
  assert.equal(displayOpens, 2, "video display re-opens on resume")
})

test("row 2253: visibilitychange before suspended commit still releases video immediately via syncHideGrace, breaks without throw, and discardHeld clears stale canvas", async t => {
  let currentWatched = true
  let isSuspended = false
  const listeners = new Set<(value: boolean) => void>()
  const watched: Watched & { set(next: boolean): void } = {
    get value() { return currentWatched },
    subscribe(fn) { listeners.add(fn); return () => { listeners.delete(fn) } },
    set(next) {
      if (currentWatched === next) return
      currentWatched = next
      for (const fn of [...listeners]) fn(next)
    },
  }
  const doc = {
    activeElement: null,
    visibilityState: "visible",
    hidden: false,
    addEventListener() {},
    removeEventListener() {},
    defaultView: { addEventListener() {}, removeEventListener() {} },
  }
  const container = {
    style: {},
    inert: false,
    ownerDocument: doc,
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return true },
    getBoundingClientRect() { return { width: 390, height: 844, x: 0, y: 0, left: 0, top: 0, right: 390, bottom: 844 } },
  } as unknown as HTMLElement
  const canvas = { hidden: true, ownerDocument: doc, width: 390, height: 844 } as unknown as HTMLCanvasElement

  let displayOpens = 0
  let displayCloses = 0
  let modeAfterSuspend = 0
  let nextCalls = 0
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 480, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-vid-2", generation: 1, device_scale_factor: 1 },
    container,
    canvas,
    watched,
    hideGraceMs: () => (isSuspended ? 0 : 60_000),
    onMode(mode) { if (isSuspended && mode === "video") modeAfterSuspend++ },
    onError() {},
    onMirror() {},
  }, {
    display: async () => {
      displayOpens++
      let closed = false
      let wakeNext: (() => void) | undefined
      return {
        documentId: "doc-vid-2",
        viewport: { width: 390, height: 844 },
        async next() {
          nextCalls++
          if (nextCalls === 1) return true
          await new Promise<void>(resolve => { wakeNext = resolve })
          // Real attachBrowserDisplay.next() returns false (or true) on close without throwing.
          return closed ? true : false
        },
        async input() { return {} },
        async close() {
          if (closed) return
          closed = true
          displayCloses++
          wakeNext?.()
        },
      }
    },
    preloadDisplay: () => {},
  })
  t.after(async () => { await page.close() })

  await wait(40)
  assert.equal(displayOpens, 1)
  assert.equal(canvas.hidden, false)

  // Simulate phone screen lock: visibilitychange fires BEFORE React commits suspended=true.
  doc.hidden = true
  doc.visibilityState = "hidden"
  watched.set(false)
  await wait(20)
  assert.equal(displayCloses, 0, "before suspended commits, grace was 60s")

  // React now commits suspended=true and calls syncHideGrace().
  isSuspended = true
  page.syncHideGrace()
  await wait(50)
  assert.equal(displayCloses, 1, "syncHideGrace must release display immediately when hidden")
  assert.equal(modeAfterSuspend, 0, "videoLoop must break immediately on videoUnwatched without post-suspend onMode")

  // Navigating while suspended discards the preserved video frame.
  const discarded = page.discardHeld()
  assert.equal(discarded, true, "discardHeld must clear preserved video canvas")
  assert.equal(canvas.hidden, true, "discarded video canvas must be hidden")
  assert.equal(canvas.width, 1)
  assert.equal(canvas.height, 1)

  // Resume cleanly (proves videoLoop exited finally without stalling in cadence.pause while hidden).
  isSuspended = false
  doc.hidden = false
  doc.visibilityState = "visible"
  watched.set(true)
  await wait(60)
  assert.equal(displayOpens, 2, "video display must resume cleanly after exiting videoLoop")
})

test("row 2253: BrowserPageSurface keeps stale-navigation guard when mirror documentId is ahead of tab.document_id on suspend", async () => {
  const { dom, cleanup } = setupPhoneDom()
  // Tab state lags at "doc-old" while the mirror stream has already painted "doc-ahead".
  const initialTab: Tab = { tab_id: "t-ahead", title: "A", url: "https://a.example/", document_id: "doc-old" }
  const kernel = makeFakeKernel([initialTab], { "t-ahead": "Ahead page content" }, "t-ahead")
  const origSend = kernel.client.send.bind(kernel.client)
  const wrappedClient: UserAppKernelClient = {
    ...kernel.client,
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const res = await origSend<T>(request)
      const op = String(request.KernelBrowser?.command?.op ?? "")
      if (op === "mirror_next") {
        const kb = (res as { KernelBrowser?: { result?: Record<string, unknown> } }).KernelBrowser?.result
        if (kb && kb.document_id === "doc-old") kb.document_id = "doc-ahead"
      }
      return res
    },
  } as unknown as UserAppKernelClient
  const controller = new KernelBrowserController({ client: () => wrappedClient, bindingKey: () => "phone", withoutBand: true, focused: true })
  const rootEl = dom.window.document.getElementById("root")!
  const root = createRoot(rootEl)
  const render = async (suspendSurfaces: boolean) => {
    await act(async () => {
      root.render(
        <KernelBrowserModal open embedded suspendSurfaces={suspendSurfaces} controller={controller} />,
      )
    })
  }
  try {
    await render(false)
    await waitFor(
      () => Boolean(visibleMirrorIframe(dom.window.document)?.contentDocument?.body?.textContent?.includes("Ahead page content")),
      2000,
      "initial mirror paint with doc-ahead",
    )

    // Suspend while runtime.documentId ("doc-ahead") leads view.tab.document_id ("doc-old").
    await render(true)
    await waitFor(() => kernel.openSubs.size === 0, 1500, "mirror released on suspend")

    // While suspended, tab navigates to doc-new / b.example -> on return, held frame MUST be discarded immediately.
    kernel.setTabs([{ tab_id: "t-ahead", title: "B", url: "https://b.example/", document_id: "doc-new" }], "t-ahead")
    kernel.setHeading("t-ahead", "Brand New Page B")
    kernel.setHoldSubscribe(true)
    await render(false)
    await waitFor(
      () => {
        const frame = visibleMirrorIframe(dom.window.document)
        return !frame || !frame.contentDocument?.body?.textContent?.includes("Ahead page content")
      },
      1500,
      "stale held page discarded when runtime.documentId led tab.document_id at suspend entry",
    )
  } finally {
    kernel.closeAllPending()
    await act(async () => { root.unmount() })
    await controller.closePages()
    cleanup()
  }
})
