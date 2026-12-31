// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, StrictMode } from "react"
import { createRoot } from "react-dom/client"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"
import type { KernelId } from "@chariox/terminal-domain"
import type { RoomBrowserClient, RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import RoomBrowser from "../terminal-os/room-browser.js"
import { phoneFeaturePreloadTarget } from "../terminal-os/programs/program-windows-chunk.js"
import { browserStyles } from "../styles/screenshot.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function setupDom(width: number, height: number) {
  const hostEl = document.body.appendChild(document.createElement("div"))
  hostEl.className = "terminal-os"
  hostEl.innerHTML = "<div class='shell'><div class='phone-bar-host'><div class='phone-controls' data-folded='true'></div></div><div class='mount-root'></div></div>"
  const style = document.createElement("style")
  style.textContent = browserStyles
  document.head.appendChild(style)
  const prevMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia")
  const prevResizeObserver = Object.getOwnPropertyDescriptor(globalThis, "ResizeObserver")
  const prevRaf = Object.getOwnPropertyDescriptor(window, "requestAnimationFrame")
  const prevCaf = Object.getOwnPropertyDescriptor(window, "cancelAnimationFrame")
  const prevRect = window.HTMLElement.prototype.getBoundingClientRect
  const prevW = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "offsetWidth")
  const prevH = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "offsetHeight")
  const prevScroll = window.Element.prototype.scrollIntoView
  for (const [side, size] of [["offsetWidth", width], ["offsetHeight", height]] as const) {
    Object.defineProperty(window.HTMLElement.prototype, side, { configurable: true, value: size })
  }
  window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: width, bottom: height,
    width, height,
    toJSON() { return this },
  }) as DOMRect
  window.Element.prototype.scrollIntoView = () => {}
  const matchMedia = (query: string) => ({
    matches: query.includes("max-width: 700px") ? width <= 700 : false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })
  Object.defineProperty(window, "matchMedia", { configurable: true, value: matchMedia })
  Object.defineProperty(window, "requestAnimationFrame", { configurable: true, value: (cb: FrameRequestCallback) => setTimeout(() => cb(performance.now()), 0) })
  Object.defineProperty(window, "cancelAnimationFrame", { configurable: true, value: (id: number) => clearTimeout(id) })
  Object.defineProperty(globalThis, "ResizeObserver", { configurable: true, value: class { observe() {} unobserve() {} disconnect() {} } })
  return {
    container: hostEl.querySelector<HTMLElement>(".mount-root")!,
    controls: hostEl.querySelector<HTMLElement>(".phone-controls")!,
    cleanup() {
      hostEl.remove()
      style.remove()
      window.HTMLElement.prototype.getBoundingClientRect = prevRect
      if (prevW) Object.defineProperty(window.HTMLElement.prototype, "offsetWidth", prevW); else Reflect.deleteProperty(window.HTMLElement.prototype, "offsetWidth")
      if (prevH) Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", prevH); else Reflect.deleteProperty(window.HTMLElement.prototype, "offsetHeight")
      window.Element.prototype.scrollIntoView = prevScroll
      if (prevMatchMedia) Object.defineProperty(window, "matchMedia", prevMatchMedia); else Reflect.deleteProperty(window, "matchMedia")
      if (prevRaf) Object.defineProperty(window, "requestAnimationFrame", prevRaf); else Reflect.deleteProperty(window, "requestAnimationFrame")
      if (prevCaf) Object.defineProperty(window, "cancelAnimationFrame", prevCaf); else Reflect.deleteProperty(window, "cancelAnimationFrame")
      if (prevResizeObserver) Object.defineProperty(globalThis, "ResizeObserver", prevResizeObserver); else Reflect.deleteProperty(globalThis, "ResizeObserver")
    },
  }
}

test("wave 3 Browser wide: paints final tab strip, toolbar, address field and single quiet loading sign before link connects", async () => {
  const env = setupDom(1440, 900)
  let resolveClient!: (client: RoomBrowserClient) => void
  const clientPromise = new Promise<RoomBrowserClient>(resolve => { resolveClient = resolve })
  const openedUrls: string[] = []
  const host: RoomBrowserHost = {
    open: () => ({ client: clientPromise, close: async () => {} }),
  }
  const container = env.container
  const root = createRoot(container)
  try {
    await act(async () => {
      root.render(
        <RoomBrowser
          host={host}
          kernelId={"kernel-wide-first-frame" as KernelId}
          roomId={null}
          ownerScope="person"
          name="Browser"
          agents={[]}
          focused
          visible
        />,
      )
    })

    // Frame 1 (while kernel link is still connecting): NO LoadingMark, final header + address field already standing.
    assert.equal(container.querySelector("[data-loading-mark]") !== null, false, "wide Browser must not paint LoadingMark while connecting")
    assert.equal(container.querySelector(".kernel-browser-tabstrip") !== null, true, "tab strip stands on frame 1")
    assert.equal(container.querySelector(".kernel-browser-toolbar") !== null, true, "toolbar stands on frame 1")
    assert.equal(container.querySelector('button[aria-label="Back"]') !== null, true, "Back button stands on frame 1")
    assert.equal(container.querySelector('button[aria-label="Forward"]') !== null, true, "Forward button stands on frame 1")
    const omnibox = container.querySelector<HTMLInputElement>(".kernel-browser-omnibox")
    assert.equal(omnibox !== null, true, "address field stands on frame 1")
    assert.match(container.textContent ?? "", /Loading page…/, "single quiet loading sign stands on frame 1")
    assert.doesNotMatch(container.textContent ?? "", /Opening the home page/, "must not show separate 'Opening the home page…' text")

    // Submitting an address before the link finishes connecting must not lose the navigation or fail with protocol 443.
    const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!
    await act(async () => {
      setValue.call(omnibox!, "https://example.test/early")
      omnibox!.dispatchEvent(new window.Event("input", { bubbles: true }))
    })
    await act(async () => {
      omnibox!.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    })

    const fakeClient = {
      localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
      async send<T>(command: unknown): Promise<T> {
        const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
        if (cmd?.op === "open" || cmd?.op === "navigate") {
          if (typeof cmd.url === "string") openedUrls.push(cmd.url)
          return {
            KernelBrowser: {
              result: {
                generation: 1,
                tab_id: "tab-early",
                active_tab_id: "tab-early",
                tabs: [{ tab_id: "tab-early", url: String(cmd.url ?? "https://example.test/"), title: "Early", document_id: "doc-early" }],
              },
            },
          } as T
        }
        return { KernelBrowser: { result: { generation: 1, tabs: [], active_tab_id: null } } } as T
      },
    } as unknown as RoomBrowserClient
    await act(async () => {
      resolveClient(fakeClient)
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    assert.ok(openedUrls.includes("https://example.test/early"), `early submitted URL must navigate once connected; got ${JSON.stringify(openedUrls)}`)
    assert.doesNotMatch(container.textContent ?? "", /protocol 443/i, "must not flash protocol 443 error for early submit")
  } finally {
    await act(async () => { root.unmount() })
    env.cleanup()
  }
})

test("wave 3 Browser phone: portals final address bar into .phone-controls and shows single quiet loading sign on frame 1", async () => {
  const env = setupDom(390, 844)
  const clientPromise = new Promise<RoomBrowserClient>(() => {})
  const host: RoomBrowserHost = {
    open: () => ({ client: clientPromise, close: async () => {} }),
  }
  const container = env.container
  const controls = env.controls
  const root = createRoot(container)
  try {
    await act(async () => {
      root.render(
        <RoomBrowser
          host={host}
          kernelId={"kernel-phone-first-frame" as KernelId}
          roomId={null}
          ownerScope="person"
          name="Browser"
          agents={[]}
          focused
          visible
        />,
      )
    })

    assert.equal(container.querySelector("[data-loading-mark]") !== null, false, "phone Browser must not paint LoadingMark while connecting")
    assert.equal(controls.dataset.phoneBrowserUrl, "true", "phone-controls hides Browser title on frame 1")
    assert.equal(controls.querySelector(".phone-browser-url-blob") !== null, true, "phone address bar stands in .phone-controls on frame 1")
    assert.equal(controls.querySelector(".phone-browser-history") !== null, true, "phone history buttons stand in .phone-controls on frame 1")
    assert.equal(controls.querySelector(".phone-browser-tabs-blob") !== null, true, "phone tabs badge stands in .phone-controls on frame 1")
    assert.match(container.textContent ?? "", /Loading page…/, "single quiet loading sign stands on phone frame 1")
    assert.doesNotMatch(container.textContent ?? "", /Opening the home page/, "phone must not show 'Opening the home page…'")
  } finally {
    await act(async () => { root.unmount() })
    env.cleanup()
  }
})

test("wave 3 Browser preload: phoneFeaturePreloadTarget resolves 'browser' so touchstart preloads room-browser chunk", () => {
  assert.equal(phoneFeaturePreloadTarget("browser"), "browser")
})

test("wave 3 Browser StrictMode: effect cleanup before connect does not reuse a disposed controller on re-run", async () => {
  const env = setupDom(1440, 900)
  let resolveSecond!: (client: RoomBrowserClient) => void
  let openCalls = 0
  const host: RoomBrowserHost = {
    open: () => {
      openCalls++
      const client = openCalls === 1
        ? new Promise<RoomBrowserClient>(() => {})
        : new Promise<RoomBrowserClient>(resolve => { resolveSecond = resolve })
      return { client, close: async () => {} }
    },
  }
  const container = env.container
  const root = createRoot(container)
  try {
    await act(async () => {
      root.render(
        <StrictMode>
          <RoomBrowser
            host={host}
            kernelId={"kernel-strict-remount" as KernelId}
            roomId={null}
            ownerScope="person"
            name="Browser"
            agents={[]}
            focused
            visible
          />
        </StrictMode>,
      )
    })
    assert.ok(openCalls >= 2, `StrictMode should run effect twice before connect; got ${openCalls}`)
    const ops: string[] = []
    const fakeClient: RoomBrowserClient = {
      localDaemonProtocolVersion: 1055,
      send: async (request: Record<string, unknown>) => {
        const kb = request.KernelBrowser as { command?: { op?: string } } | undefined
        const op = kb?.command?.op ?? Object.keys(request)[0] ?? "unknown"
        ops.push(op)
        if (op === "state" || op === "state_wait" || op === "window_access") {
          return { KernelBrowser: { result: { running: true, tabs: [], generation: 1, revision: "1" } } }
        }
        return { KernelBrowser: { result: { running: true, tab: { tab_id: "t-strict", url: "https://example.test/strict", title: "Strict", active: true }, tabs: [{ tab_id: "t-strict", url: "https://example.test/strict", title: "Strict", active: true }], generation: 1, revision: "2" } } }
      },
    } as unknown as RoomBrowserClient
    await act(async () => {
      resolveSecond(fakeClient)
      await new Promise(resolve => setTimeout(resolve, 80))
    })
    assert.ok(ops.includes("open"), `re-mounted controller must not be disposed and must open home tab when browser starts empty; got ops=${JSON.stringify(ops)}`)
  } finally {
    await act(async () => { root.unmount() })
    env.cleanup()
  }
})
