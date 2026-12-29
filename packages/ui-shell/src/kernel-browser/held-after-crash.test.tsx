// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"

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
        const frame = { sequence: 1, document_id: "doc-2", css_width: 768, css_height: 842, kind: "png" };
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

for (const embedded of [false, true]) {
  test(`row 3072: held-back tab shows one plain line and Reload button in page area, never returns after Reload (embedded=${embedded})`, async t => {
    const env = setupDom()
    let held = true
    const navigated: string[] = []
    const currentTab = () => held
      ? {
          tab_id: "tab-held",
          document_id: "doc-1",
          url: "about:blank",
          title: "Tab held back after browser crash (reload to restore)",
          held_after_crash: true,
          active: true,
          can_go_back: true,
          can_go_forward: false,
        }
      : {
          tab_id: "tab-held",
          document_id: "doc-2",
          url: "https://example.test/restored",
          title: "Restored Page",
          active: true,
          can_go_back: true,
          can_go_forward: false,
        }

    const client: UserAppKernelClient = {
      localDaemonProtocolVersion: 549,
      onKernelEvent: () => () => {},
      async send<T>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> {
        const command = request.KernelBrowser?.command ?? {}
        if (command.op === "state" || command.op === "start") {
          return { KernelBrowser: { result: { generation: 1, active_tab_id: "tab-held", tabs: [currentTab()] } } } as T
        }
        if (command.op === "navigate") {
          navigated.push(String(command.url))
          held = false
          return { KernelBrowser: { result: { generation: 1, active_tab_id: "tab-held", tabs: [currentTab()] } } } as T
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
      root.render(<KernelBrowserModal controller={controller} open embedded={embedded} />)
    })
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 30))
    })

    // 1) Page area shows the centered cannot-open look (no corner plate, no banner).
    const heldView = env.dom.window.document.querySelector("[data-held-after-crash='true']")
    assert.ok(heldView, "held-back tab must render inside the page area with data-held-after-crash=true")
    assert.ok(heldView.classList.contains("kernel-browser-empty"), "held-back page uses the existing cannot-open page container")
    assert.equal(env.dom.window.document.querySelector(".kernel-browser-notice"), null, "held-back tab must not render a floating plate")
    assert.equal(env.dom.window.document.querySelector(".kernel-browser-layer")?.getAttribute("data-background"), "true", "underlying page layer must stay hidden while held so prior page never bleeds through glass")
    const message = heldView.querySelector(".kernel-browser-empty-message")?.textContent?.trim() ?? ""
    assert.ok(message.length > 0 && message.length <= 90, `expected one short line, got "${message}"`)
    assert.doesNotMatch(message, /quarantin|renderer|crash|about:blank|kernel|MP-|MD-|process/i, `message must avoid technical words, got "${message}"`)

    // 2) Exactly one Reload button that reloads the held-back tab.
    const buttons = [...heldView.querySelectorAll("button")]
    assert.equal(buttons.length, 1, "held-back page must have exactly one button")
    assert.equal(buttons[0]!.textContent, "Reload")

    await act(async () => {
      buttons[0]!.click()
    })
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 40))
    })

    assert.deepEqual(navigated, ["about:blank"], "Reload must send navigate(about:blank) so the kernel resumes the held URL")
    assert.equal(env.dom.window.document.querySelector("[data-held-after-crash='true']"), null, "held-back view must disappear after Reload")
    assert.equal(env.dom.window.document.querySelector(".kernel-browser-layer")?.getAttribute("data-background"), null, "underlying page layer must become visible again after Reload")

    // 3) Subsequent state refresh must never bring the held-back page back by itself.
    await act(async () => {
      await controller.refreshWindowAccess(true)
    })
    assert.equal(env.dom.window.document.querySelector("[data-held-after-crash='true']"), null, "held-back view must not return after subsequent state reads")
  })
}
