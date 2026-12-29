// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"
import { isVideoFallback } from "./page-runtime.js"
import { browserStyles } from "../styles/screenshot.js"

const stubPresenterUrl = `data:text/javascript,${encodeURIComponent(`
export async function attachBrowserDisplay(_canvas, _transport, _tab, options) {
  let presented = false;
  return {
    binding: { css_width: 768, css_height: 842, device_scale_factor: 1 },
    running: true,
    error: null,
    start() {
      if (presented) return;
      presented = true;
      queueMicrotask(() => {
        const frame = { sequence: 1, document_id: "doc-1", css_width: 768, css_height: 842, kind: "png" };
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

function setupDom() {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  dom.window.HTMLElement.prototype.scrollIntoView = () => {}
  for (const [side, size] of [["offsetWidth", 768], ["offsetHeight", 842]] as const) {
    Object.defineProperty(dom.window.HTMLElement.prototype, side, { configurable: true, value: size })
  }
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: 768, bottom: 842, width: 768, height: 842,
    toJSON() { return this },
  }) as DOMRect
  const values: Record<string, unknown> = {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    HTMLCanvasElement: dom.window.HTMLCanvasElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    CustomEvent: dom.window.CustomEvent,
    navigator: dom.window.navigator,
    addEventListener: dom.window.addEventListener.bind(dom.window),
    removeEventListener: dom.window.removeEventListener.bind(dom.window),
    requestAnimationFrame: dom.window.requestAnimationFrame.bind(dom.window),
    cancelAnimationFrame: dom.window.cancelAnimationFrame.bind(dom.window),
    __CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__: stubPresenterUrl,
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
    IS_REACT_ACT_ENVIRONMENT: true,
  }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) {
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  }
  return {
    dom,
    cleanup() {
      for (const [key, old] of before) {
        if (old) Object.defineProperty(globalThis, key, old)
        else delete (globalThis as Record<string, unknown>)[key]
      }
      dom.window.close()
    },
  }
}

test("row 3071: isVideoFallback distinguishes whole-page video fallback from navigation preview and mirror mode", () => {
  assert.equal(isVideoFallback("video", false), true)
  assert.equal(isVideoFallback("video", true), false)
  assert.equal(isVideoFallback("mirror", false), false)
  assert.equal(isVideoFallback("recovering", false), false)
  assert.equal(isVideoFallback(null, false), false)
  assert.doesNotMatch(browserStyles, /Video fallback/i)
  assert.match(browserStyles, /\.kernel-browser-page:has\(> \.kernel-browser-notice\) \.kernel-browser-typing-lost/)
})

test("row 3071: whole-page video fallback shows no visible plate, exposes state attributes, and keeps real failure notices", async t => {
  const env = setupDom()
  const tab = {
    tab_id: "tab-1",
    document_id: "doc-1",
    url: "https://example.test/article",
    title: "Article",
    active: true,
    can_go_back: false,
    can_go_forward: false,
  }
  // Protocol 549 has no DOM mirror v2, so startBrowserPage enters whole-page video fallback directly.
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 549,
    onKernelEvent: () => () => {},
    async send<T>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> {
      const command = request.KernelBrowser?.command ?? {}
      if (command.op === "state" || command.op === "start") {
        return { KernelBrowser: { result: { generation: 1, tabs: [tab] } } } as T
      }
      return { KernelBrowser: { result: {} } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  let unmount = async () => {}
  t.after(async () => {
    await unmount()
    controller.dispose()
    env.cleanup()
  })
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const host = env.dom.window.document.body.appendChild(env.dom.window.document.createElement("div"))
  const root = createRoot(host)
  unmount = () => act(async () => { root.unmount() })

  await act(async () => {
    root.render(<KernelBrowserModal controller={controller} open />)
  })
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 40))
  })

  const page = env.dom.window.document.querySelector(".kernel-browser-page") as HTMLElement | null
  const surface = env.dom.window.document.querySelector(".kernel-browser-page-surface") as HTMLElement | null
  assert.ok(page, "browser page container must render")
  assert.ok(surface, "browser page surface must render")
  assert.equal(surface.dataset.paintMode, "video", "surface must enter video paint mode")

  // 1) No visible "Video fallback" plate or text over the page.
  assert.equal(env.dom.window.document.querySelector(".kernel-browser-notice"), null, "video fallback must not draw a notice plate over the page")
  assert.doesNotMatch(env.dom.window.document.body.textContent ?? "", /video fallback/i, "video fallback words must not appear in rendered text")

  // 2) State remains readable via attributes for tests, agents, and diagnostics.
  assert.equal(page.dataset.paintMode, "video", "page container must expose data-paint-mode=video")
  assert.equal(page.dataset.videoFallback, "true", "page container must expose data-video-fallback=true")

  // 3) Real failures keep their sentence even while in video fallback.
  await act(async () => {
    ;(controller as unknown as { error: string | null }).error = "The browser timed out. Try again."
    root.render(<KernelBrowserModal controller={controller} open />)
  })
  const alertNotice = env.dom.window.document.querySelector(".kernel-browser-notice")
  assert.equal(alertNotice?.getAttribute("role"), "alert")
  assert.equal(alertNotice?.textContent, "The browser timed out. Try again.")

  // 4) Restarting notice keeps its sentence.
  await act(async () => {
    ;(controller as unknown as { error: string | null }).error = null
    ;(controller as unknown as { restarting: boolean }).restarting = true
    root.render(<KernelBrowserModal controller={controller} open />)
  })
  const restartNotice = env.dom.window.document.querySelector(".kernel-browser-notice")
  assert.equal(restartNotice?.getAttribute("role"), "status")
  assert.match(restartNotice?.textContent ?? "", /restarting/i)

  // 5) Stopped page notice keeps its sentence and Try again action.
  await act(async () => {
    ;(controller as unknown as { restarting: boolean }).restarting = false
    Object.defineProperty(controller, "pageStopped", { configurable: true, get: () => true })
    root.render(<KernelBrowserModal controller={controller} open />)
  })
  const stoppedNotice = env.dom.window.document.querySelector(".kernel-browser-notice")
  assert.equal(stoppedNotice?.getAttribute("role"), "status")
  assert.match(stoppedNotice?.textContent ?? "", /The page view stopped\./)
  assert.equal(stoppedNotice?.querySelector(".kernel-browser-notice-action")?.textContent, "Try again")
})
