// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { materialSurfaces } from "../terminal-os/material-surface-styles.js"
import { screenshotStyles } from "../styles/screenshot.js"
import { ScreenLockedContext } from "../terminal-os/screen-lock-context.js"
import { clearTerminalViewCache } from "../terminal/terminal-view-cache-store.js"
import { keepTerminalScreensOf, keptTerminalScreenBytes, recordKeptTerminalOutput, terminalScreenKey } from "../terminal-os/kept-terminal-screens.js"
import { KernelBrowserModal } from "./modal.js"
import { BrowserPageSurface } from "./BrowserPageSurface.js"
import type { BrowserView, KernelBrowserController } from "./controller.js"
import {
  bestBrowserPicture,
  browserPictureBytes,
  clearAllBrowserPictures,
  forgetBrowserRoomPictures,
  forgetBrowserTabPictures,
  MAX_BROWSER_PICTURE_BYTES,
  newestBrowserPicture,
  pruneBrowserTabPictures,
  rememberBrowserPicture,
  setBrowserPicturesSuspended,
} from "./last-picture.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function makeView(overrides: { tabId: string; url: string; documentId: string; generation?: number; attachmentRevision?: number }): BrowserView {
  const client = {
    localDaemonProtocolVersion: 1050,
    send: async () => ({ KernelBrowser: { result: { ok: true } } }),
    subscribe: () => () => {},
    display: undefined,
  } as unknown as BrowserView["client"]
  return {
    client,
    tab: {
      tab_id: overrides.tabId,
      url: overrides.url,
      title: overrides.url,
      document_id: overrides.documentId,
    },
    generation: overrides.generation ?? 1,
    attachmentRevision: overrides.attachmentRevision ?? 1,
    deviceScaleFactor: 1,
  }
}

test("Wave 2 Browser: loading surface is transparent and cached picture never stretches via object-fit: contain", () => {
  assert.match(
    materialSurfaces,
    /\.kernel-browser-page-surface\[data-paint-mode="loading"\]\s*\{[^}]*background:\s*transparent/,
    "loading BrowserPageSurface must stay transparent until first frame paints",
  )
  assert.match(
    screenshotStyles,
    /\.kernel-browser-page-picture\s*\{[^}]*object-fit:\s*contain/,
    "cached Browser picture must use object-fit: contain so it never stretches",
  )
})

test("Wave 2 Browser: mounting BrowserPageSurface checks size match, cross-kernel isolation, tab switch/close, lock, and sign-out", async t => {
  clearAllBrowserPictures()
  setBrowserPicturesSuspended(false)
  const previousObserver = window.ResizeObserver
  const previousGlobalObserver = (globalThis as Record<string, unknown>).ResizeObserver
  const FakeResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver
  window.ResizeObserver = FakeResizeObserver
  ;(globalThis as Record<string, unknown>).ResizeObserver = FakeResizeObserver

  const container = document.body.appendChild(document.createElement("div"))
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
    clearAllBrowserPictures()
    setBrowserPicturesSuspended(false)
    window.ResizeObserver = previousObserver
    ;(globalThis as Record<string, unknown>).ResizeObserver = previousGlobalObserver
  })

  const imgDesktop = `data:image/jpeg;base64,${"A".repeat(120)}`
  const imgOtherKernel = `data:image/jpeg;base64,${"B".repeat(120)}`
  rememberBrowserPicture(
    { tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" },
    imgDesktop,
    "kernel-1",
    { width: 1200, height: 800 },
    "room-1",
  )
  rememberBrowserPicture(
    { tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" },
    imgOtherKernel,
    "kernel-2",
    { width: 1200, height: 800 },
    "room-2",
  )

  // 1. Mount matching machine & matching size (generation 2 reuses generation 1 picture of same kernel + doc + url + size)
  const viewGen2 = makeView({ tabId: "tab-1", url: "https://example.com/a", documentId: "doc-1", generation: 2 })
  await act(async () => {
    root.render(
      <ScreenLockedContext.Provider value={false}>
        <BrowserPageSurface
          view={viewGen2}
          kernelId="kernel-1"
          roomId="room-1"
          paneSize={{ width: 1200, height: 800 }}
          onMode={() => {}}
          onError={() => {}}
        />
      </ScreenLockedContext.Provider>,
    )
  })
  const shown = container.querySelector<HTMLImageElement>("img.kernel-browser-page-picture")
  assert.ok(shown, "matching kernel/tab/url/size must paint cached picture on mount")
  assert.equal(shown.getAttribute("src"), imgDesktop, "must paint kernel-1's picture, never kernel-2's")

  // 2. Resize to phone width (390x700): MUST NOT stretch desktop 1200x800 picture — shows plain loading surface instead
  await act(async () => {
    root.render(
      <ScreenLockedContext.Provider value={false}>
        <BrowserPageSurface
          view={viewGen2}
          kernelId="kernel-1"
          roomId="room-1"
          paneSize={{ width: 390, height: 700 }}
          onMode={() => {}}
          onError={() => {}}
        />
      </ScreenLockedContext.Provider>,
    )
  })
  assert.equal(container.querySelector("img.kernel-browser-page-picture"), null, "resized pane must not show stretched old-size picture")

  // 3. Switching to another tab/URL must never show Tab 1's picture or overwrite Tab 2's cache with Tab 1
  const viewTab2 = makeView({ tabId: "tab-2", url: "https://example.com/b", documentId: "doc-2", generation: 1 })
  await act(async () => {
    root.render(
      <ScreenLockedContext.Provider value={false}>
        <BrowserPageSurface
          view={viewTab2}
          kernelId="kernel-1"
          roomId="room-1"
          paneSize={{ width: 1200, height: 800 }}
          onMode={() => {}}
          onError={() => {}}
        />
      </ScreenLockedContext.Provider>,
    )
  })
  assert.equal(container.querySelector("img.kernel-browser-page-picture"), null, "unvisited tab 2 must not inherit tab 1 picture")
  assert.equal(bestBrowserPicture({ tab_id: "tab-2", generation: 1, document_id: "doc-2", url: "https://example.com/b" }, "kernel-1", { width: 1200, height: 800 }), null)

  // 4. Local tab close evicts picture AND blocks any late unmount save for that closed tab
  forgetBrowserTabPictures("kernel-1", "tab-1")
  assert.equal(bestBrowserPicture({ tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" }, "kernel-1"), null)
  assert.equal(newestBrowserPicture("kernel-1"), null, "closing tab must clear newest picture of that kernel too")
  rememberBrowserPicture({ tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" }, imgDesktop, "kernel-1", { width: 1200, height: 800 }, "room-1")
  assert.equal(bestBrowserPicture({ tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" }, "kernel-1"), null, "unmount cleanup after tab close must not re-save closed tab picture")

  // 5. Remote tab close via pruneBrowserTabPictures evicts vanished tab without touching another Room's tab
  rememberBrowserPicture({ tab_id: "tab-remote", generation: 1, document_id: "doc-r", url: "https://example.com/r" }, imgDesktop, "kernel-1", { width: 1200, height: 800 }, "room-1")
  pruneBrowserTabPictures("kernel-1", new Set(["tab-2"]), "room-1")
  assert.equal(bestBrowserPicture({ tab_id: "tab-remote", generation: 1, document_id: "doc-r", url: "https://example.com/r" }, "kernel-1"), null, "remotely closed tab must be evicted")
  assert.equal(bestBrowserPicture({ tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" }, "kernel-2"), imgOtherKernel, "other machine's tab stays intact")

  // 6. Room close evicts only that Room's pictures
  forgetBrowserRoomPictures("kernel-2", "room-2")
  assert.equal(bestBrowserPicture({ tab_id: "tab-1", generation: 1, document_id: "doc-1", url: "https://example.com/a" }, "kernel-2"), null, "closing Room must evict its Browser pictures")

  // 7. Screen lock wipes everything AND blocks any snapshot while lock is going up
  rememberBrowserPicture({ tab_id: "tab-lock", generation: 1, document_id: "doc-l", url: "https://example.com/l" }, imgDesktop, "kernel-1", { width: 1200, height: 800 }, "room-1")
  setBrowserPicturesSuspended(true)
  assert.equal(bestBrowserPicture({ tab_id: "tab-lock", generation: 1, document_id: "doc-l", url: "https://example.com/l" }, "kernel-1"), null, "screen lock must clear all pictures immediately")
  rememberBrowserPicture({ tab_id: "tab-lock-2", generation: 1, document_id: "doc-l2", url: "https://example.com/l2" }, imgDesktop, "kernel-1", { width: 1200, height: 800 }, "room-1")
  assert.equal(browserPictureBytes(), 0, "no picture may be taken while lock is up")
  setBrowserPicturesSuspended(false)

  // 8. Sign-out via clearTerminalViewCache wipes all kept Browser pictures AND kept terminal screens
  const signoutHost = {}
  const stopSignoutTerm = keepTerminalScreensOf(signoutHost)
  recordKeptTerminalOutput(signoutHost, terminalScreenKey("kernel-1", null, "signout-t"), new TextEncoder().encode("priv"), 4, true)
  assert.ok(keptTerminalScreenBytes(signoutHost) > 0)
  rememberBrowserPicture({ tab_id: "tab-signout", generation: 1, document_id: "doc-s", url: "https://example.com/s" }, imgDesktop, "kernel-1", { width: 1200, height: 800 }, "room-1")
  assert.ok(browserPictureBytes() > 0)
  await clearTerminalViewCache()
  assert.equal(browserPictureBytes(), 0, "sign-out must wipe all kept Browser pictures")
  assert.equal(keptTerminalScreenBytes(signoutHost), 0, "sign-out must wipe all kept terminal screens")
  stopSignoutTerm()
  assert.equal(bestBrowserPicture({ tab_id: "tab-signout", generation: 1, document_id: "doc-s", url: "https://example.com/s" }, "kernel-1"), null)
})

test("Wave 2 Browser: total cached pictures stay strictly within MAX_BROWSER_PICTURE_BYTES across all tabs", () => {
  clearAllBrowserPictures()
  setBrowserPicturesSuspended(false)
  const chunkSize = Math.floor(MAX_BROWSER_PICTURE_BYTES / 3)
  const big = "data:image/jpeg;base64," + "X".repeat(chunkSize)
  for (let i = 0; i < 6; i += 1) {
    rememberBrowserPicture(
      { tab_id: `tab-budget-${i}`, generation: 1, document_id: `doc-${i}`, url: `https://example.com/${i}` },
      big,
      "kernel-budget",
      { width: 1000, height: 700 },
    )
    assert.ok(browserPictureBytes() <= MAX_BROWSER_PICTURE_BYTES, `total bytes ${browserPictureBytes()} must stay <= ${MAX_BROWSER_PICTURE_BYTES}`)
  }
  assert.equal(bestBrowserPicture({ tab_id: "tab-budget-0", generation: 1, document_id: "doc-0", url: "https://example.com/0" }, "kernel-budget"), null, "oldest tab must be evicted under byte cap")
  assert.ok(bestBrowserPicture({ tab_id: "tab-budget-5", generation: 1, document_id: "doc-5", url: "https://example.com/5" }, "kernel-budget"), "newest tab stays within byte cap")
  clearAllBrowserPictures()
})

test("Wave 2 Browser: switching tabs saves painted video canvas under the DRAWN tab/url/size (never the next render) and lock takes no picture", async t => {
  clearAllBrowserPictures()
  setBrowserPicturesSuspended(false)
  const stubPresenterUrl = `data:text/javascript,${encodeURIComponent(`
export async function attachBrowserDisplay(canvas, _transport, _tab, options) {
  let presented = false;
  return {
    binding: { css_width: 800, css_height: 600, device_scale_factor: 1 },
    running: true,
    error: null,
    start() {
      if (presented) return;
      presented = true;
      queueMicrotask(() => {
        canvas.width = 800;
        canvas.height = 600;
        const frame = { sequence: 1, document_id: "doc-a", css_width: 800, css_height: 600, kind: "png" };
        options.onAccepted?.(frame);
        options.onPresented?.(frame, { decodedAt: 0 });
      });
    },
    async next() { return true; },
    async close() {},
    async input() { return {}; },
  };
}
`)}`
  const previous = {
    presenter: (globalThis as Record<string, unknown>).__CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__,
    resizeObserver: window.ResizeObserver,
    globalResizeObserver: (globalThis as Record<string, unknown>).ResizeObserver,
    intersectionObserver: (globalThis as Record<string, unknown>).IntersectionObserver,
    windowIntersectionObserver: (window as unknown as Record<string, unknown>).IntersectionObserver,
    toDataURL: window.HTMLCanvasElement.prototype.toDataURL,
    getContext: window.HTMLCanvasElement.prototype.getContext,
    getBoundingClientRect: window.HTMLElement.prototype.getBoundingClientRect,
    raf: window.requestAnimationFrame,
    caf: window.cancelAnimationFrame,
    globalRaf: (globalThis as Record<string, unknown>).requestAnimationFrame,
    globalCaf: (globalThis as Record<string, unknown>).cancelAnimationFrame,
    hidden: Object.getOwnPropertyDescriptor(document, "hidden"),
    visibilityState: Object.getOwnPropertyDescriptor(document, "visibilityState"),
  }
  const tabAPixels = `data:image/jpeg;base64,${"P".repeat(120)}`
  let toDataUrlCalls = 0
  ;(globalThis as Record<string, unknown>).__CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__ = stubPresenterUrl
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" })
  const FakeResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver
  window.ResizeObserver = FakeResizeObserver
  ;(globalThis as Record<string, unknown>).ResizeObserver = FakeResizeObserver
  const FakeIntersectionObserver = class {
    constructor(private readonly cb: (entries: Array<{ isIntersecting: boolean; target: unknown }>) => void) {}
    observe(target: unknown) { this.cb([{ isIntersecting: true, target }]) }
    unobserve() {}
    disconnect() {}
  }
  ;(globalThis as Record<string, unknown>).IntersectionObserver = FakeIntersectionObserver
  ;(window as unknown as Record<string, unknown>).IntersectionObserver = FakeIntersectionObserver
  window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: 800, bottom: 600, width: 800, height: 600, toJSON() { return this },
  }) as DOMRect
  const raf = ((cb: FrameRequestCallback) => setTimeout(() => cb(0), 0)) as unknown as typeof window.requestAnimationFrame
  const caf = ((id: number) => clearTimeout(id)) as unknown as typeof window.cancelAnimationFrame
  window.requestAnimationFrame = raf
  window.cancelAnimationFrame = caf
  ;(globalThis as Record<string, unknown>).requestAnimationFrame = raf
  ;(globalThis as Record<string, unknown>).cancelAnimationFrame = caf
  window.HTMLCanvasElement.prototype.getContext = (() => ({
    drawImage() {},
    getImageData: () => ({ data: new Uint8ClampedArray([10, 20, 30, 255]) }),
  })) as unknown as typeof window.HTMLCanvasElement.prototype.getContext
  window.HTMLCanvasElement.prototype.toDataURL = function () {
    toDataUrlCalls += 1
    return tabAPixels
  }

  const container = document.body.appendChild(document.createElement("div"))
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
    clearAllBrowserPictures()
    setBrowserPicturesSuspended(false)
    ;(globalThis as Record<string, unknown>).__CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__ = previous.presenter
    window.ResizeObserver = previous.resizeObserver
    ;(globalThis as Record<string, unknown>).ResizeObserver = previous.globalResizeObserver
    ;(globalThis as Record<string, unknown>).IntersectionObserver = previous.intersectionObserver
    ;(window as unknown as Record<string, unknown>).IntersectionObserver = previous.windowIntersectionObserver
    window.HTMLCanvasElement.prototype.toDataURL = previous.toDataURL
    window.HTMLCanvasElement.prototype.getContext = previous.getContext
    window.HTMLElement.prototype.getBoundingClientRect = previous.getBoundingClientRect
    window.requestAnimationFrame = previous.raf
    window.cancelAnimationFrame = previous.caf
    ;(globalThis as Record<string, unknown>).requestAnimationFrame = previous.globalRaf
    ;(globalThis as Record<string, unknown>).cancelAnimationFrame = previous.globalCaf
    if (previous.hidden) Object.defineProperty(document, "hidden", previous.hidden)
    else delete (document as unknown as Record<string, unknown>).hidden
    if (previous.visibilityState) Object.defineProperty(document, "visibilityState", previous.visibilityState)
    else delete (document as unknown as Record<string, unknown>).visibilityState
  })

  const makeVideoView = (tabId: string, url: string, documentId: string): BrowserView => ({
    client: {
      localDaemonProtocolVersion: 1050,
      onKernelEvent: () => () => {},
      send: async (request: { KernelBrowser?: { command?: Record<string, unknown> } }) => {
        const op = request.KernelBrowser?.command?.op
        if (op === "mirror_subscribe") throw Error("MD-2: mirror_unavailable")
        if (op === "display_subscribe") return { KernelBrowser: { result: { subscription_id: `d-${tabId}`, push: "running", css_width: 800, css_height: 600, device_scale_factor: 1 } } }
        return { KernelBrowser: { result: { ok: true } } }
      },
    } as unknown as BrowserView["client"],
    tab: { tab_id: tabId, url, title: tabId, document_id: documentId },
    generation: 1,
    attachmentRevision: 1,
    deviceScaleFactor: 1,
  })

  const modes: string[] = []
  const errors: string[] = []
  const viewA = makeVideoView("tab-a", "https://example.com/a", "doc-a")
  await act(async () => {
    root.render(
      <ScreenLockedContext.Provider value={false}>
        <BrowserPageSurface
          view={viewA}
          kernelId="kernel-draw"
          roomId="room-draw"
          paneSize={{ width: 800, height: 600 }}
          onMode={m => modes.push(m)}
          onError={err => errors.push(err)}
        />
      </ScreenLockedContext.Provider>,
    )
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.ok(modes.includes("video"), `expected video paint mode, got modes=${JSON.stringify(modes)} errors=${JSON.stringify(errors)}`)

  // Switch props to Tab B on the SAME mounted component: cleanup runs AFTER render updated latest.current = viewB!
  const viewB = makeVideoView("tab-b", "https://example.com/b", "doc-b")
  await act(async () => {
    root.render(
      <ScreenLockedContext.Provider value={false}>
        <BrowserPageSurface
          view={viewB}
          kernelId="kernel-draw"
          roomId="room-draw"
          paneSize={{ width: 800, height: 600 }}
          onMode={m => modes.push(m)}
          onError={() => {}}
        />
      </ScreenLockedContext.Provider>,
    )
    await new Promise(resolve => setTimeout(resolve, 40))
  })

  assert.equal(
    bestBrowserPicture({ tab_id: "tab-a", generation: 1, document_id: "doc-a", url: "https://example.com/a" }, "kernel-draw", { width: 800, height: 600 }),
    tabAPixels,
    "Tab A's drawn canvas must be saved under Tab A's own tab/url/size",
  )
  assert.equal(
    bestBrowserPicture({ tab_id: "tab-b", generation: 1, document_id: "doc-b", url: "https://example.com/b" }, "kernel-draw", { width: 800, height: 600 }),
    null,
    "Tab A's pixels must NEVER be saved under Tab B's address",
  )
  // Verify the saved size rejects a mismatched narrow pane (390x700)
  assert.equal(
    bestBrowserPicture({ tab_id: "tab-a", generation: 1, document_id: "doc-a", url: "https://example.com/a" }, "kernel-draw", { width: 390, height: 700 }),
    null,
    "Tab A's 800x600 picture must not be returned for a resized 390x700 pane",
  )

  // Now lock the screen and unmount: NO picture may be taken while lock is going up!
  const callsBeforeLock = toDataUrlCalls
  setBrowserPicturesSuspended(true)
  await act(async () => {
    root.render(
      <ScreenLockedContext.Provider value={true}>
        <div />
      </ScreenLockedContext.Provider>,
    )
  })
  assert.equal(toDataUrlCalls, callsBeforeLock, "unmounting during screen lock must not snapshot canvas")
  assert.equal(browserPictureBytes(), 0, "all Browser pictures must be gone on screen lock")
})

test("Wave 2 Browser: newestBrowserPicture is scoped per (kernel, roomId) and modal prunes when last tab was closed remotely", async t => {
  clearAllBrowserPictures()
  setBrowserPicturesSuspended(false)
  const imgRoomA = "data:image/jpeg;base64,ROOMA_SECRET_PAGE"
  const imgStandalone = "data:image/jpeg;base64,STANDALONE_PAGE"
  rememberBrowserPicture(
    { tab_id: "tab-a", generation: 1, document_id: "doc-a", url: "https://private.example/a" },
    imgRoomA,
    "kernel-shared",
    { width: 1000, height: 700 },
    "room-a",
  )

  // Room B and standalone Browser (roomId = null) on the same kernel must NEVER see Room A's newest picture
  assert.equal(
    newestBrowserPicture("kernel-shared", { width: 1000, height: 700 }, "room-a"),
    imgRoomA,
    "Room A keeps its own newest picture",
  )
  assert.equal(
    newestBrowserPicture("kernel-shared", { width: 1000, height: 700 }, "room-b"),
    null,
    "Room B on the same kernel must not flash Room A's newest picture",
  )
  assert.equal(
    newestBrowserPicture("kernel-shared", { width: 1000, height: 700 }, null),
    null,
    "standalone BrowserWindow on the same kernel must not flash Room A's newest picture",
  )

  // Mount real KernelBrowserModal for Room B while opening with no layers yet: must NOT render Room A's image!
  const makeStubController = (homeOpening: boolean): KernelBrowserController => ({
    tabs: [],
    current: null,
    retained: [],
    closing: new Set<string>(),
    dialogs: [],
    downloads: [],
    busy: false,
    homeOpening,
    stateLoaded: !homeOpening,
    homeOpened: !homeOpening,
    cannotStart: false,
    restarting: false,
    error: null,
    notice: null,
    chromeWindow: null,
    withoutBand: false,
    bandUnavailable: null,
    popups: [],
    audioTabs: new Set<string>(),
    subscribe: () => () => {},
    watch: () => () => {},
    syncDeviceScaleFactor: () => {},
    displayReadinessFor: () => ({ ready: false, pending: false }),
    rawClient: () => null,
    bandClient: () => null,
    agentIn: () => undefined,
    openHome: async () => {},
    isTabWarm: () => false,
    selectTab: () => {},
    warmTab: () => {},
    open: async () => null,
    close: async () => {},
    navigate: async () => {},
    history: async () => {},
    reload: async () => {},
    retry: async () => {},
    setViewport: () => {},
    reset: () => {},
    replyDialog: async () => {},
    dismissNotice: () => {},
  } as unknown as KernelBrowserController)

  const prevScrollIntoView = window.HTMLElement.prototype.scrollIntoView
  window.HTMLElement.prototype.scrollIntoView = () => {}
  const container = document.body.appendChild(document.createElement("div"))
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
    window.HTMLElement.prototype.scrollIntoView = prevScrollIntoView
    clearAllBrowserPictures()
  })

  await act(async () => {
    root.render(
      <KernelBrowserModal
        controller={makeStubController(true)}
        open
        embedded
        kernelId="kernel-shared"
        roomId="room-b"
      />,
    )
  })
  assert.equal(
    container.querySelector("img.kernel-browser-page-picture"),
    null,
    "opening Room B's KernelBrowserModal must never flash Room A's kept picture",
  )

  // Standalone Browser opening must also never flash Room A's kept picture
  await act(async () => {
    root.render(
      <KernelBrowserModal
        controller={makeStubController(true)}
        open
        embedded
        kernelId="kernel-shared"
        roomId={null}
      />,
    )
  })
  assert.equal(
    container.querySelector("img.kernel-browser-page-picture"),
    null,
    "opening standalone KernelBrowserModal must never flash Room A's kept picture",
  )

  // Remotely closing the LAST tab while unmounted: when Room A mounts settled (!opening && tabs.length === 0),
  // modal must prune Room A's stale picture (without touching standalone's picture!)
  rememberBrowserPicture(
    { tab_id: "tab-standalone", generation: 1, document_id: "doc-s", url: "https://example.com/standalone" },
    imgStandalone,
    "kernel-shared",
    { width: 1000, height: 700 },
    null,
  )
  await act(async () => {
    root.render(
      <KernelBrowserModal
        controller={makeStubController(false)}
        open
        embedded
        kernelId="kernel-shared"
        roomId="room-a"
      />,
    )
  })
  assert.equal(
    bestBrowserPicture({ tab_id: "tab-a", generation: 1, document_id: "doc-a", url: "https://private.example/a" }, "kernel-shared"),
    null,
    "settled empty KernelBrowserModal must evict Room A's remotely closed last tab",
  )
  assert.equal(
    newestBrowserPicture("kernel-shared", { width: 1000, height: 700 }, "room-a"),
    null,
    "settled empty KernelBrowserModal must evict Room A's newest picture",
  )
  assert.equal(
    bestBrowserPicture({ tab_id: "tab-standalone", generation: 1, document_id: "doc-s", url: "https://example.com/standalone" }, "kernel-shared"),
    imgStandalone,
    "pruning Room A must not evict standalone Browser's picture on the same kernel",
  )
})
