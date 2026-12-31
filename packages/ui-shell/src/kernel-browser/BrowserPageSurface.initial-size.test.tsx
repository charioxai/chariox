// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { BrowserPageSurface } from "./BrowserPageSurface.js"
import type { BrowserView } from "./controller.js"
import { getBrowserKeyboardTarget } from "./phone-keyboard-sink.js"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"

const stubPresenterUrl = `data:text/javascript,${encodeURIComponent(`
export async function attachBrowserDisplay(_canvas, _transport, _tab, options) {
  let presented = false;
  const dims = globalThis.__r2347OnAttach?.() ?? { css_width: 768, css_height: 842 };
  return {
    binding: { css_width: dims.css_width, css_height: dims.css_height, device_scale_factor: 1 },
    running: true,
    error: null,
    start() {
      if (presented) return;
      presented = true;
      queueMicrotask(() => {
        const frame = { sequence: 1, document_id: "doc-3", css_width: dims.css_width, css_height: dims.css_height, kind: "png" };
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

function setupDom(initialPanel: { width: number; height: number }) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true })
  let panel = { ...initialPanel }, drawn = 1
  for (const [side, axis] of [["offsetWidth", "width"], ["offsetHeight", "height"]] as const) Object.defineProperty(dom.window.HTMLElement.prototype, side, { configurable: true, get: () => panel[axis] })
  const resizeCallbacks: Array<(entries?: unknown[]) => void> = []
  const origRect = dom.window.HTMLElement.prototype.getBoundingClientRect
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: panel.width * drawn, bottom: panel.height * drawn,
    width: panel.width * drawn, height: panel.height * drawn,
    toJSON() { return this },
  }) as DOMRect
  dom.window.requestAnimationFrame = ((cb: FrameRequestCallback) => setTimeout(() => cb(0), 0)) as unknown as typeof dom.window.requestAnimationFrame
  dom.window.cancelAnimationFrame = ((id: number) => clearTimeout(id)) as unknown as typeof dom.window.cancelAnimationFrame
  const restore = new Map<string, PropertyDescriptor | undefined>()
  for (const [key, value] of Object.entries({
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    CustomEvent: dom.window.CustomEvent,
    requestAnimationFrame: dom.window.requestAnimationFrame,
    cancelAnimationFrame: dom.window.cancelAnimationFrame,
    __CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__: stubPresenterUrl,
    IS_REACT_ACT_ENVIRONMENT: true,
    ResizeObserver: class {
      constructor(callback: (entries?: unknown[]) => void) { resizeCallbacks.push(callback) }
      observe() {}
      disconnect() {}
    },
    IntersectionObserver: class {
      private cb: (entries: Array<{ isIntersecting: boolean; target: unknown }>) => void
      constructor(cb: (entries: Array<{ isIntersecting: boolean; target: unknown }>) => void) { this.cb = cb }
      observe(target: unknown) { this.cb([{ isIntersecting: true, target }]) }
      unobserve() {}
      disconnect() {}
    },
    createImageBitmap: async () => ({ width: panel.width || 768, height: panel.height || 842, close() {} }),
    OffscreenCanvas: class {
      width: number
      height: number
      constructor(width: number, height: number) { this.width = width; this.height = height }
      getContext() { return { drawImage() {} } }
    },
  })) {
    restore.set(key, Object.getOwnPropertyDescriptor(globalThis, key))
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  }
  dom.window.HTMLCanvasElement.prototype.getContext = (() => ({
    drawImage() {},
    getImageData: () => ({ data: new Uint8ClampedArray([10, 20, 30, 255]) }),
  })) as unknown as typeof dom.window.HTMLCanvasElement.prototype.getContext
  const cleanup = () => {
    dom.window.HTMLElement.prototype.getBoundingClientRect = origRect
    for (const [key, desc] of restore) {
      if (desc) Object.defineProperty(globalThis, key, desc)
      else delete (globalThis as Record<string, unknown>)[key]
    }
    dom.window.close()
  }
  return {
    dom,
    setPanel(next: { width: number; height: number }) {
      panel = { ...next }
      for (const cb of resizeCallbacks) cb([{ contentRect: next }])
    },
    /** The scale the window is drawn at while it opens; its layout keeps its size. */
    setDrawn(scale: number) { drawn = scale },
    cleanup,
  }
}

test("Row 1449: BrowserPageSurface seeds --mirror-frame-width/height before first packet and during video handover", async () => {
  const env = setupDom({ width: 768, height: 842 })
  const listeners = new Set<(event: unknown) => void>()
  const releaseNext: Array<() => void> = []
  let mirrorSubscribeCount = 0
  let mirrorWidthAtSubscribe = ""
  let mirrorHeightAtSubscribe = ""
  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)

  const client = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: (listener: (event: unknown) => void) => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "mirror_subscribe") {
        mirrorSubscribeCount++
        const el = host.querySelector(".kernel-browser-mirror") as HTMLElement | null
        mirrorWidthAtSubscribe = el?.style.getPropertyValue("--mirror-frame-width") ?? ""
        mirrorHeightAtSubscribe = el?.style.getPropertyValue("--mirror-frame-height") ?? ""
        return { KernelBrowser: { result: { subscription_id: "m1" } } } as T
      }
      if (command.op === "mirror_next") {
        await new Promise<void>(resolve => { releaseNext.push(resolve) })
        return { KernelBrowser: { result: {} } } as T
      }
      if (command.op === "display_subscribe") {
        return { KernelBrowser: { result: { subscription_id: "d1" } } } as T
      }
      if (command.op === "display_next") {
        await new Promise<void>(resolve => { releaseNext.push(resolve) })
        return { KernelBrowser: { result: { frame_sent: false } } } as T
      }
      if (command.op === "resize") {
        return { KernelBrowser: { result: { width: command.width, height: command.height } } } as T
      }
      return { KernelBrowser: { result: {} } } as T
    },
  }

  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = {
    client,
    tab: { tab_id: "tab-1", document_id: "doc-1", url: "https://www.debian.org/", title: "Debian" },
    generation: 1,
    deviceScaleFactor: 2,
    attachmentRevision: 1,
  } as unknown as BrowserView

  try {
    await act(async () => {
      root.render(<BrowserPageSurface view={view} onMode={() => {}} onError={() => {}} />)
    })
    const containerEl = host.querySelector(".kernel-browser-mirror") as HTMLElement | null
    assert.ok(containerEl, "mirror container should be mounted")
    assert.equal(
      containerEl.style.getPropertyValue("--mirror-frame-width"),
      "768px",
      "mirror container must seed --mirror-frame-width before the first packet arrives (prevents 1280px -> 768px layout transition CLS)",
    )
    assert.equal(
      containerEl.style.getPropertyValue("--mirror-frame-height"),
      "842px",
      "mirror container must seed --mirror-frame-height before the first packet arrives",
    )

    // Resizing before the first packet arrives must also update the mirror frame size immediately.
    await act(async () => {
      env.setPanel({ width: 640, height: 720 })
    })
    assert.equal(containerEl.style.getPropertyValue("--mirror-frame-width"), "640px")
    assert.equal(containerEl.style.getPropertyValue("--mirror-frame-height"), "720px")

    // If mirror_subscribe already ran on mount, the size must have been seeded prior to subscribing.
    if (mirrorSubscribeCount > 0) {
      assert.equal(mirrorWidthAtSubscribe, "768px")
      assert.equal(mirrorHeightAtSubscribe, "842px")
    }
  } finally {
    await act(async () => { root.unmount() })
    for (const r of releaseNext.splice(0)) r()
    env.cleanup()
  }
})

test("Row 1449: BrowserPageSurface seeds --mirror-frame-width/height when container starts 0x0 and resizes before first packet, and honors fixedViewport", async () => {
  const env = setupDom({ width: 0, height: 0 })
  const releaseNext: Array<() => void> = []
  const client = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "mirror_subscribe") return { KernelBrowser: { result: { subscription_id: "m1" } } } as T
      if (command.op === "mirror_next" || command.op === "display_next") {
        await new Promise<void>(resolve => { releaseNext.push(resolve) })
      }
      return { KernelBrowser: { result: {} } } as T
    },
  }

  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = {
    client,
    tab: { tab_id: "tab-2", document_id: "doc-2", url: "https://www.debian.org/", title: "Debian" },
    generation: 1,
    deviceScaleFactor: 2,
    attachmentRevision: 1,
  } as unknown as BrowserView

  try {
    // 1. Starts 0x0 -> ResizeObserver delivers 768x842 before first packet.
    await act(async () => {
      root.render(<BrowserPageSurface view={view} onMode={() => {}} onError={() => {}} />)
    })
    const container = host.querySelector(".kernel-browser-mirror") as HTMLElement
    assert.equal(container.style.getPropertyValue("--mirror-frame-width"), "")
    await act(async () => {
      env.setPanel({ width: 768, height: 842 })
    })
    assert.equal(container.style.getPropertyValue("--mirror-frame-width"), "768px")
    assert.equal(container.style.getPropertyValue("--mirror-frame-height"), "842px")

    // 2. fixedViewport seeds immediately even when host starts 0x0.
    await act(async () => {
      root.render(<BrowserPageSurface view={view} fixedViewport={{ width: 390, height: 844 }} onMode={() => {}} onError={() => {}} />)
    })
    const fixedContainer = host.querySelector(".kernel-browser-mirror") as HTMLElement
    assert.equal(fixedContainer.style.getPropertyValue("--mirror-frame-width"), "390px")
    assert.equal(fixedContainer.style.getPropertyValue("--mirror-frame-height"), "844px")
  } finally {
    await act(async () => { root.unmount() })
    for (const r of releaseNext.splice(0)) r()
    env.cleanup()
  }
})

test("Row 1449: BrowserPageSurface updates --mirror-frame-width/height while paintMode is video and skips legacy kernels", async () => {
  const env = setupDom({ width: 768, height: 842 })
  const listeners = new Set<(event: unknown) => void>()
  const releaseNext: Array<() => void> = []
  let frameSent = false
  let modeSeen = ""

  const makeClient = (protocolVersion: number) => ({
    localDaemonProtocolVersion: protocolVersion,
    onKernelEvent: (listener: (event: unknown) => void) => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "mirror_subscribe") {
        // Trigger fallback to video so paintMode becomes "video"
        throw Error("MD-2: mirror_unavailable")
      }
      if (command.op === "display_subscribe") {
        if (!frameSent) {
          frameSent = true
          setTimeout(() => {
            for (const listener of listeners) {
              listener({
                event: "kernel_browser_frame",
                subscription_id: "d1",
                frame: {
                  subscription_id: "d1", tab_id: "tab-3", generation: 1, document_id: "doc-3",
                  sequence: 1, width: 768, height: 842, css_width: 768, css_height: 842,
                  device_scale_factor: 1, kind: "png", data: "AA==",
                },
              })
            }
          }, 10)
        }
        return { KernelBrowser: { result: { subscription_id: "d1", push: "running", css_width: 768, css_height: 842, device_scale_factor: 1 } } } as T
      }
      if (command.op === "display_ack") {
        return { KernelBrowser: { result: { push: "running" } } } as T
      }
      if (command.op === "resize") return { KernelBrowser: { result: { width: command.width, height: command.height } } } as T
      return { KernelBrowser: { result: {} } } as T
    },
  })

  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = {
    client: makeClient(webFeatureMinimumProtocolVersion),
    tab: { tab_id: "tab-3", document_id: "doc-3", url: "https://www.youtube.com/", title: "YouTube" },
    generation: 1,
    deviceScaleFactor: 1,
    attachmentRevision: 1,
  } as unknown as BrowserView

  try {
    await act(async () => {
      root.render(<BrowserPageSurface view={view} onMode={m => { modeSeen = m }} onError={() => {}} />)
    })
    for (let i = 0; i < 60 && modeSeen !== "video"; i++) {
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.equal(modeSeen, "video", "test setup should enter video mode")
    const container = host.querySelector(".kernel-browser-mirror") as HTMLElement
    await act(async () => { env.setPanel({ width: 640, height: 720 }) })
    assert.equal(container.style.getPropertyValue("--mirror-frame-width"), "640px", "hidden mirror container must track pane size while paintMode is video")
    assert.equal(container.style.getPropertyValue("--mirror-frame-height"), "720px")

    // Row 1524: a page shown as one whole picture with sound may be only music: it does not hold the screen on.
    let held = 0
    Object.defineProperty(env.dom.window.navigator, "wakeLock", { configurable: true, value: {
      request: async () => { held += 1; return { released: false, release: async () => { held -= 1 } } },
    } })
    await act(async () => {
      root.render(<BrowserPageSurface view={{ ...view, tab: { ...view.tab, audible: true } }} onMode={() => {}} onError={() => {}} />)
    })
    assert.equal(held, 0)

    // Legacy kernels (< live-resize protocol) must not set --mirror-frame-width/height from BrowserPageSurface.
    const legacyView = {
      ...view,
      client: makeClient(443),
      attachmentRevision: 2,
    } as unknown as BrowserView
    await act(async () => {
      root.render(<BrowserPageSurface view={legacyView} onMode={() => {}} onError={() => {}} />)
    })
    const legacyContainer = host.querySelector(".kernel-browser-mirror") as HTMLElement
    assert.equal(legacyContainer.style.getPropertyValue("--mirror-frame-width"), "")
    assert.equal(legacyContainer.style.getPropertyValue("--mirror-frame-height"), "")
  } finally {
    await act(async () => { root.unmount() })
    for (const r of releaseNext.splice(0)) r()
    env.cleanup()
  }
})

test("Row 1666: typing that is thrown away is shown to the person, also in the quiet Room view", async () => {
  const env = setupDom({ width: 768, height: 842 })
  const releaseNext: Array<() => void> = [], errors: string[] = []
  const client = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "mirror_subscribe") return { KernelBrowser: { result: { subscription_id: "m1" } } } as T
      if (command.op === "mirror_next" || command.op === "display_next") await new Promise<void>(resolve => { releaseNext.push(resolve) })
      return { KernelBrowser: { result: {} } } as T
    },
  }
  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = { client, tab: { tab_id: "tab-3", document_id: "doc-3", url: "https://www.debian.org/", title: "Debian" }, generation: 1, deviceScaleFactor: 2, attachmentRevision: 1 } as unknown as BrowserView
  const notice = () => host.querySelector(".kernel-browser-typing-lost")
  const type = (count: number) => act(async () => {
    const keyboard = getBrowserKeyboardTarget(host.querySelector("canvas"))!
    for (let i = 0; i < count; i++) keyboard.sendKey("ArrowLeft")
  })
  try {
    await act(async () => { root.render(<BrowserPageSurface view={view} quiet onMode={() => {}} onError={message => { errors.push(message) }} />) })
    await type(256)
    assert.equal(notice(), null, "typing that only waits is not reported")
    await type(1)
    assert.equal(notice()?.getAttribute("role"), "alert")
    assert.match(notice()!.textContent!, /Type them again/)
    assert.equal(errors.at(-1), notice()!.textContent)
  } finally {
    await act(async () => { root.unmount() })
    for (const r of releaseNext.splice(0)) r()
    env.cleanup()
  }
})

test("Row 2285: a window that is drawn smaller while it opens asks the page for its true size only", async () => {
  const env = setupDom({ width: 432, height: 752 })
  env.setDrawn(.95)
  const asked: string[] = [], releaseNext: Array<() => void> = []
  const client = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "resize") { asked.push(`${command.width}x${command.height}`); return { KernelBrowser: { result: { width: command.width, height: command.height } } } as T }
      if (command.op === "mirror_subscribe") return { KernelBrowser: { result: { subscription_id: "m1" } } } as T
      if (command.op === "mirror_next" || command.op === "display_next") await new Promise<void>(resolve => { releaseNext.push(resolve) })
      return { KernelBrowser: { result: {} } } as T
    },
  }
  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = { client, tab: { tab_id: "tab-1", document_id: "doc-1", url: "https://www.debian.org/", title: "Debian" }, generation: 1, deviceScaleFactor: 2, attachmentRevision: 1 } as unknown as BrowserView
  const surface = (suspended: boolean) => <BrowserPageSurface view={view} suspended={suspended} onMode={() => {}} onError={() => {}} />
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 400)) })
  try {
    await act(async () => { root.render(surface(false)) })
    const frame = host.querySelector(".kernel-browser-mirror") as HTMLElement
    assert.equal(frame.style.getPropertyValue("--mirror-frame-width"), "432px")
    await settle()
    // The window goes away and opens again: the same movement, the same page.
    await act(async () => { root.render(surface(true)) })
    await act(async () => { root.render(surface(false)) })
    await settle()
    env.setDrawn(1)
    await act(async () => { env.setPanel({ width: 432, height: 752 }) })
    await settle()
    assert.deepEqual([...new Set(asked)], ["432x752"], "the page is laid out once, at the size the window has")
    assert.equal(frame.style.getPropertyValue("--mirror-frame-width"), "432px")
  } finally {
    await act(async () => { root.unmount() })
    for (const r of releaseNext.splice(0)) r()
    env.cleanup()
  }
})

test("Row 2347: enlarging while displayReady is false reconciles to the enlarged size as soon as displayReady returns true", async () => {
  const env = setupDom({ width: 640, height: 360 })
  const releaseNext: Array<() => void> = []
  const resizes: Array<{ width: number; height: number }> = []
  const listeners = new Set<(value: boolean) => void>()
  let ready = true
  const displayReady = {
    get value() { return ready },
    subscribe(fn: (value: boolean) => void) { listeners.add(fn); return () => { listeners.delete(fn) } },
    set(next: boolean) { ready = next; for (const fn of [...listeners]) fn(next) },
  }
  const client = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "mirror_subscribe") return { KernelBrowser: { result: { subscription_id: "m1" } } } as T
      if (command.op === "mirror_next" || command.op === "display_next") {
        await new Promise<void>(resolve => { releaseNext.push(resolve) })
      }
      if (command.op === "resize") {
        resizes.push({ width: Number(command.width), height: Number(command.height) })
        return { KernelBrowser: { result: { width: command.width, height: command.height } } } as T
      }
      return { KernelBrowser: { result: {} } } as T
    },
  }
  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = { client, tab: { tab_id: "tab-r2347-1", document_id: "doc-1", url: "https://example.com/", title: "Example" }, generation: 1, deviceScaleFactor: 1, attachmentRevision: 1 } as unknown as BrowserView
  try {
    await act(async () => {
      root.render(<BrowserPageSurface view={view} displayReady={displayReady} onMode={() => {}} onError={() => {}} />)
    })
    await act(async () => { await new Promise(r => setTimeout(r, 30)) })
    assert.deepEqual(resizes.at(-1), { width: 640, height: 360 })

    // Display becomes temporarily unready while user enlarges Browser window to 1200x900.
    await act(async () => {
      displayReady.set(false)
      env.setPanel({ width: 1200, height: 900 })
      await new Promise(r => setTimeout(r, 30))
    })
    assert.deepEqual(resizes.at(-1), { width: 640, height: 360 }, "resize is gated while displayReady is false")

    // Display returns ready: surface must automatically send resize(1200, 900) without shrinking/enlarging again.
    await act(async () => {
      displayReady.set(true)
      await new Promise(r => setTimeout(r, 30))
    })
    assert.deepEqual(resizes.at(-1), { width: 1200, height: 900 }, "enlarged size must reconcile as soon as displayReady flips back to true")
  } finally {
    await act(async () => { root.unmount() })
    for (const r of releaseNext.splice(0)) r()
    env.cleanup()
  }
})

test("Row 2347: becoming current when another tab already resized the shared window swaps a stale small video display without waiting", async () => {
  const env = setupDom({ width: 768, height: 842 })
  let attaches = 0
  ;(globalThis as { __r2347OnAttach?: () => { css_width: number; css_height: number } }).__r2347OnAttach = () => {
    attaches++
    return attaches === 1 ? { css_width: 768, css_height: 842 } : { css_width: 1200, css_height: 900 }
  }
  let modeSeen = ""
  const resizeCache: { generation: number; last?: string; done?: { key: string; width: number; height: number } } = {
    generation: 1,
    last: "768x842",
    done: { key: "768x842", width: 768, height: 842 },
  }
  const client = {
    localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
    onKernelEvent: () => () => {},
    send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "mirror_subscribe") throw Error("MD-2: mirror_unavailable")
      return { KernelBrowser: { result: {} } } as T
    },
  }
  const host = env.dom.window.document.createElement("div")
  env.dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)
  const view = {
    client,
    tab: { tab_id: "tab-r2347-2", document_id: "doc-3", url: "https://example.com/video", title: "Video" },
    generation: 1,
    deviceScaleFactor: 1,
    attachmentRevision: 1,
  } as unknown as BrowserView
  try {
    // 1. Paint this tab in video mode at 768x842.
    await act(async () => {
      root.render(<BrowserPageSurface view={view} current={true} resizeCache={resizeCache} onMode={m => { modeSeen = m }} onError={() => {}} />)
    })
    for (let i = 0; i < 60 && modeSeen !== "video"; i++) {
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.equal(modeSeen, "video")
    assert.equal(attaches, 1)
    // 2. Switch to another tab; that tab enlarges the shared window to 1200x900 and updates resizeCache.
    await act(async () => {
      root.render(<BrowserPageSurface view={view} current={false} resizeCache={resizeCache} onMode={m => { modeSeen = m }} onError={() => {}} />)
    })
    env.setPanel({ width: 1200, height: 900 })
    resizeCache.last = "1200x900"
    resizeCache.done = { key: "1200x900", width: 1200, height: 900 }
    // 3. Switching back to this tab reconciles immediately and replaces the stale 768x842 video display with a fresh 1200x900 subscription.
    await act(async () => {
      root.render(<BrowserPageSurface view={view} current={true} resizeCache={resizeCache} onMode={m => { modeSeen = m }} onError={() => {}} />)
    })
    for (let i = 0; i < 60 && attaches < 2; i++) {
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    }
    assert.ok(attaches >= 2, "becoming current after another tab resized the shared window must swap the stale video display immediately")
  } finally {
    delete (globalThis as { __r2347OnAttach?: unknown }).__r2347OnAttach
    await act(async () => { root.unmount() })
    env.cleanup()
  }
})
