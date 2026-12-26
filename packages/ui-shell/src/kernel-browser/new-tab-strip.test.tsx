// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"
import type { KernelBrowserModal as KernelBrowserModalType } from "./modal.js"

async function loadModal(): Promise<typeof KernelBrowserModalType> {
  return (await import("./modal.js")).KernelBrowserModal
}

function setupDom(t: test.TestContext) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  dom.window.Element.prototype.scrollIntoView = () => {}
  const values: Record<string, unknown> = {
    window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, HTMLInputElement: dom.window.HTMLInputElement, Element: dom.window.Element, Node: dom.window.Node, Event: dom.window.Event, CustomEvent: dom.window.CustomEvent,
    requestAnimationFrame: dom.window.requestAnimationFrame.bind(dom.window), cancelAnimationFrame: dom.window.cancelAnimationFrame.bind(dom.window),
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true,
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

const tab1 = { tab_id: "tab-1", url: "https://example.test/", title: "Example", document_id: "doc-1", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }
const tab2 = { tab_id: "tab-2", url: "https://www.google.com/", title: "Google", document_id: "doc-2", generation: 1, active: true, ready: true, can_go_back: false, can_go_forward: false }

test("row 2034: pressing New tab shows the new tab slot immediately so + does not jump when the machine answers", async t => {
  const { dom, onCleanup } = setupDom(t)
  let resolveOpen: ((value: unknown) => void) | null = null
  const tabs = [tab1]
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const op = request?.KernelBrowser?.command?.op
      if (op === "state" || op === "window_access") {
        return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs } } } as T
      }
      if (op === "open") {
        return await new Promise<T>(resolve => { resolveOpen = resolve as (value: unknown) => void })
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab").length, 1, "starts with one tab")

  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.kernel-browser-new-tab")
  assert.ok(newTabBtn, "renders desktop New tab + button")

  // Press + while the machine's open response is still in flight.
  await act(async () => { newTabBtn.click() })
  assert.ok(resolveOpen, "dispatched open command")

  const tabsDuringOpen = [...dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-tab")]
  assert.equal(tabsDuringOpen.length, 2, "new tab slot appears immediately on press so + moves at press time, not 170 ms later")
  assert.equal(tabsDuringOpen[0]!.hasAttribute("data-selected"), false, "previous tab yields selection while opening")
  assert.equal(tabsDuringOpen[0]!.querySelector('[role="tab"]')?.getAttribute("tabindex"), "0", "previous tab stays keyboard-focusable while pending tab is disabled")
  assert.equal(tabsDuringOpen[1]!.hasAttribute("data-selected"), true, "pending new tab takes selection at the end of the strip")
  assert.equal(tabsDuringOpen[1]!.querySelector('[role="tab"]')?.getAttribute("aria-busy"), "true")

  // A repeated Ctrl+T while open() is still in flight must not cancel the pending tab slot.
  const winEl = dom.window.document.querySelector<HTMLElement>(".kernel-browser-window")!
  await act(async () => {
    winEl.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "t", ctrlKey: true, bubbles: true, cancelable: true }))
    await Promise.resolve()
  })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab").length, 2, "Ctrl+T while busy keeps the pending slot intact")

  // Now the machine answers with the real tab-2: tab count stays 2 (0 px shift of +).
  await act(async () => {
    tabs.push(tab2)
    resolveOpen!({ KernelBrowser: { result: { generation: 1, tab_id: "tab-2", active_tab_id: "tab-2", tabs: [...tabs] } } })
    await Promise.resolve()
  })

  const tabsAfterOpen = [...dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-tab")]
  assert.equal(tabsAfterOpen.length, 2, "real tab replaces pending slot without shifting +")
  assert.equal(tabsAfterOpen[1]!.hasAttribute("data-selected"), true)
  assert.equal(tabsAfterOpen[1]!.querySelector('[role="tab"]')?.getAttribute("data-tab-id"), "tab-2")
  assert.equal(tabsAfterOpen[1]!.querySelector('[role="tab"]')?.getAttribute("aria-busy"), null)
})

test("row 2034: failed New tab press removes the pending slot and restores previous tab selection", async t => {
  const { dom, onCleanup } = setupDom(t)
  let rejectOpen: ((reason?: unknown) => void) | null = null
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const op = request?.KernelBrowser?.command?.op
      if (op === "open") {
        return await new Promise<T>((_resolve, reject) => { rejectOpen = reject })
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: "tab-1", tabs: [tab1] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.kernel-browser-new-tab")!

  await act(async () => { newTabBtn.click() })
  assert.equal(dom.window.document.querySelectorAll(".kernel-browser-tab").length, 2)

  await act(async () => {
    rejectOpen!(new Error("tab limit reached"))
    await Promise.resolve()
  })
  const tabsAfterFailure = [...dom.window.document.querySelectorAll<HTMLElement>(".kernel-browser-tab")]
  assert.equal(tabsAfterFailure.length, 1, "pending slot clears after open fails")
  assert.equal(tabsAfterFailure[0]!.hasAttribute("data-selected"), true, "previous tab regains selection")
})

for (const delayMs of [0, 150, 600]) {
  test(`row 2465: desktop New tab focuses address immediately and loses zero typed letters (${delayMs} ms open)`, async t => {
    const { dom, onCleanup } = setupDom(t)
    const tabs = [{ ...tab1 }]
    const navigated: Array<{ tabId: string | undefined; url: string }> = []
    let finishOpen: (() => void) | null = null
    const client: UserAppKernelClient = {
      localDaemonProtocolVersion: 454,
      async send<T>(request: any) {
        const cmd = request?.KernelBrowser?.command
        const op = cmd?.op
        if (op === "open") {
          await new Promise<void>(resolve => {
            if (delayMs === 0) { finishOpen = resolve; resolve() }
            else { finishOpen = resolve; setTimeout(resolve, delayMs) }
          })
          tabs.push({ ...tab2 })
          return { KernelBrowser: { result: { generation: 1, tab_id: "tab-2", active_tab_id: "tab-2", tabs: [...tabs] } } } as T
        }
        if (op === "navigate") {
          navigated.push({ tabId: cmd.tab_id, url: cmd.url })
          const target = tabs.find(item => item.tab_id === cmd.tab_id)
          if (target) target.url = cmd.url
          return { KernelBrowser: { result: { generation: 1, tab_id: cmd.tab_id, active_tab_id: cmd.tab_id, tabs: [...tabs] } } } as T
        }
        return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs: [...tabs] } } } as T
      },
    }
    const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
    onCleanup(() => controller.dispose())
    await controller.refreshWindowAccess(true)

    const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
    const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
    const root = createRoot(container)
    onCleanup(async () => { await act(async () => { root.unmount() }) })

    await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
    const address = dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")!
    const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.kernel-browser-new-tab")!
    assert.ok(address && newTabBtn)

    const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, "value")!.set!
    const typeChar = async (ch: string) => {
      assert.equal(dom.window.document.activeElement === address, true, `address must already have focus before typing '${ch}' (active=${dom.window.document.activeElement?.tagName})`)
      const start = address.selectionStart ?? address.value.length
      const end = address.selectionEnd ?? address.value.length
      const next = address.value.slice(0, start) + ch + address.value.slice(end)
      await act(async () => {
        setter.call(address, next)
        address.setSelectionRange(start + ch.length, start + ch.length)
        address.dispatchEvent(new dom.window.Event("input", { bubbles: true }))
      })
    }

    // Click New tab and immediately type while open() is still pending.
    await act(async () => { newTabBtn.click() })
    assert.equal(dom.window.document.activeElement === address, true, "cursor is in the address field immediately at New tab press")
    if (delayMs > 0) {
      assert.equal(address.value, "", "address field is cleared for the new tab immediately while open() is pending")
    } else if (address.value) {
      assert.equal(address.selectionStart, 0, "if 0 ms open already populated the home URL, it must be fully selected")
      assert.equal(address.selectionEnd, address.value.length)
    }

    for (const ch of "https") await typeChar(ch)
    assert.equal(address.value, "https", "characters typed during open() stay intact")

    // Wait for open() to finish (tab-2 arrives with https://www.google.com/).
    assert.ok(finishOpen)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, delayMs + 25)) })
    assert.equal(dom.window.document.activeElement === address, true, "address keeps focus after tab-2 arrives")
    assert.equal(address.value, "https", "tab-2 arrival must not overwrite or wipe text already typed")

    // Continue typing the rest of the URL after tab-2 arrived (must NOT have been re-selected/wiped).
    for (const ch of "://example.org") await typeChar(ch)
    assert.equal(address.value, "https://example.org", "continuing to type appends cleanly without selection wipe")

    await act(async () => {
      address.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 25))
    })
    assert.equal(navigated.length, 1)
    assert.equal(navigated[0]!.tabId, "tab-2")
    assert.equal(navigated[0]!.url, "https://example.org")
  })
}

test("row 2465: submitting an address before slow open() resolves navigates the newly opened tab without yanking focus back", async t => {
  const { dom, onCleanup } = setupDom(t)
  const tabs = [{ ...tab1 }]
  const navigated: Array<{ tabId: string | undefined; url: string }> = []
  let resolveOpen: (() => void) | null = null
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const cmd = request?.KernelBrowser?.command
      if (cmd?.op === "open") {
        await new Promise<void>(resolve => { resolveOpen = resolve })
        tabs.push({ ...tab2 })
        return { KernelBrowser: { result: { generation: 1, tab_id: "tab-2", active_tab_id: "tab-2", tabs: [...tabs] } } } as T
      }
      if (cmd?.op === "navigate") {
        navigated.push({ tabId: cmd.tab_id, url: cmd.url })
        return { KernelBrowser: { result: { generation: 1, tab_id: cmd.tab_id, active_tab_id: cmd.tab_id, tabs: [...tabs] } } } as T
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs: [...tabs] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  const address = dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")!
  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.kernel-browser-new-tab")!
  const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, "value")!.set!

  await act(async () => { newTabBtn.click() })
  assert.equal(dom.window.document.activeElement === address, true, "address focused immediately on New tab")
  await act(async () => {
    setter.call(address, "https://fast.example")
    address.dispatchEvent(new dom.window.Event("input", { bubbles: true }))
  })
  await act(async () => {
    address.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
  })
  assert.equal(dom.window.document.activeElement === address, false, "Enter blurs the address field immediately")

  // Now open() finishes late: navigate must target tab-2 and focus must NOT jump back to address.
  await act(async () => {
    resolveOpen!()
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(navigated.length, 1)
  assert.equal(navigated[0]!.tabId, "tab-2")
  assert.equal(navigated[0]!.url, "https://fast.example")
  assert.equal(dom.window.document.activeElement === address, false, "late open() completion must not yank focus back into the address box")
})

test("row 2465: phone New tab in tab sheet focuses address immediately after sheet closes without losing typed letters", async t => {
  const { dom, onCleanup } = setupDom(t)
  Object.defineProperty(dom.window, "innerWidth", { configurable: true, value: 390 })
  dom.window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width"),
    media: query,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() { return false },
    onchange: null,
  })) as unknown as typeof window.matchMedia
  const prevMatchMedia = Object.getOwnPropertyDescriptor(globalThis, "matchMedia")
  Object.defineProperty(globalThis, "matchMedia", { configurable: true, writable: true, value: dom.window.matchMedia })
  onCleanup(() => {
    if (prevMatchMedia) Object.defineProperty(globalThis, "matchMedia", prevMatchMedia)
    else delete (globalThis as Record<string, unknown>).matchMedia
  })

  const tabs = [{ ...tab1 }]
  let resolveOpen: (() => void) | null = null
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const cmd = request?.KernelBrowser?.command
      if (cmd?.op === "open") {
        await new Promise<void>(resolve => { resolveOpen = resolve })
        tabs.push({ ...tab2 })
        return { KernelBrowser: { result: { generation: 1, tab_id: "tab-2", active_tab_id: "tab-2", tabs: [...tabs] } } } as T
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs: [...tabs] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
  const shell = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  shell.className = "terminal-os"
  const inner = shell.appendChild(dom.window.document.createElement("div"))
  inner.className = "shell"
  const container = inner.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  const tabsBtn = dom.window.document.querySelector<HTMLButtonElement>("[data-phone-browser-tabs]")!
  assert.ok(tabsBtn, "renders phone tabs button")

  await act(async () => { tabsBtn.click() })
  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.phone-browser-new-tab")!
  assert.ok(newTabBtn, "renders phone sheet New tab button")

  await act(async () => { newTabBtn.click() })
  const address = dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")!
  assert.ok(address, "renders phone address input")
  assert.equal(dom.window.document.activeElement === address, true, "phone address input takes focus immediately when New tab is pressed")
  assert.equal(address.value, "", "phone address input is empty immediately")
  assert.equal(address.closest(".phone-browser-url-edit")?.hasAttribute("data-editing"), true, "phone address edit bar is revealed immediately")

  const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setter.call(address, "https")
    address.dispatchEvent(new dom.window.Event("input", { bubbles: true }))
  })
  await act(async () => {
    resolveOpen!()
    await Promise.resolve()
  })
  assert.equal(address.value, "https", "typed characters survive phone open() resolution")
  assert.equal(dom.window.document.activeElement === address, true, "phone address keeps focus after open() resolves")
})

test("row 2465: phone New tab focuses portaled address bar immediately when sheet closes and clears desktop inert", async t => {
  const { dom, onCleanup } = setupDom(t)
  Object.defineProperty(dom.window, "innerWidth", { configurable: true, value: 390 })
  dom.window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width"),
    media: query,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() { return false },
    onchange: null,
  })) as unknown as typeof window.matchMedia
  const prevMatchMedia = Object.getOwnPropertyDescriptor(globalThis, "matchMedia")
  Object.defineProperty(globalThis, "matchMedia", { configurable: true, writable: true, value: dom.window.matchMedia })
  onCleanup(() => {
    if (prevMatchMedia) Object.defineProperty(globalThis, "matchMedia", prevMatchMedia)
    else delete (globalThis as Record<string, unknown>).matchMedia
  })

  const tabs = [{ ...tab1 }]
  let resolveOpen: (() => void) | null = null
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>(request: any) {
      const cmd = request?.KernelBrowser?.command
      if (cmd?.op === "open") {
        await new Promise<void>(resolve => { resolveOpen = resolve })
        tabs.push({ ...tab2 })
        return { KernelBrowser: { result: { generation: 1, tab_id: "tab-2", active_tab_id: "tab-2", tabs: [...tabs] } } } as T
      }
      return { KernelBrowser: { result: { generation: 1, active_tab_id: tabs[tabs.length - 1]!.tab_id, tabs: [...tabs] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
  const shell = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  shell.className = "terminal-os"
  const inner = shell.appendChild(dom.window.document.createElement("div"))
  inner.className = "shell"
  const barHost = inner.appendChild(dom.window.document.createElement("div"))
  barHost.className = "phone-bar-host"
  const controls = barHost.appendChild(dom.window.document.createElement("div"))
  controls.className = "phone-controls"
  const desktop = inner.appendChild(dom.window.document.createElement("div"))
  desktop.className = "desktop"
  const root = createRoot(desktop)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  const tabsBtn = controls.querySelector<HTMLButtonElement>("[data-phone-browser-tabs]")!
  assert.ok(tabsBtn, "tabs button is portaled into .phone-controls")

  await act(async () => { tabsBtn.click() })
  // Simulate PhoneSheetControls marking .desktop inert while the tab sheet is open (which unmounts the portal).
  await act(async () => {
    desktop.setAttribute("inert", "")
    ;(desktop as HTMLElement & { inert: boolean }).inert = true
    await Promise.resolve()
  })
  assert.equal(controls.querySelector("input.kernel-browser-omnibox"), null, "portal unmounts while desktop is inert under sheet")

  const newTabBtn = dom.window.document.querySelector<HTMLButtonElement>("button.phone-browser-new-tab")!
  assert.ok(newTabBtn)
  await act(async () => {
    // Clearing inert happens in PhoneSheetControls layout cleanup during the same commit as setOpen(false).
    desktop.removeAttribute("inert")
    ;(desktop as HTMLElement & { inert: boolean }).inert = false
    newTabBtn.click()
  })
  const address = controls.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")!
  assert.ok(address, "portaled address input remounts synchronously on sheet close")
  assert.equal(dom.window.document.activeElement === address, true, "portaled address input takes focus immediately without waiting for open()")
  assert.equal(address.value, "")

  const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, "value")!.set!
  await act(async () => {
    setter.call(address, "https")
    address.dispatchEvent(new dom.window.Event("input", { bubbles: true }))
  })
  await act(async () => {
    resolveOpen!()
    await Promise.resolve()
  })
  assert.equal(address.value, "https")
  assert.equal(dom.window.document.activeElement === address, true)
})

test("row 2465: tapping the phone address field on a loaded URL selects the full URL after compact display expands", async t => {
  const { dom, onCleanup } = setupDom(t)
  Object.defineProperty(dom.window, "innerWidth", { configurable: true, value: 390 })
  dom.window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width"),
    media: query,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() { return false },
    onchange: null,
  })) as unknown as typeof window.matchMedia
  const prevMatchMedia = Object.getOwnPropertyDescriptor(globalThis, "matchMedia")
  Object.defineProperty(globalThis, "matchMedia", { configurable: true, writable: true, value: dom.window.matchMedia })
  onCleanup(() => {
    if (prevMatchMedia) Object.defineProperty(globalThis, "matchMedia", prevMatchMedia)
    else delete (globalThis as Record<string, unknown>).matchMedia
  })

  const loadedTab = { ...tab1, url: "https://example.com/news" }
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 454,
    async send<T>() {
      return { KernelBrowser: { result: { generation: 1, active_tab_id: loadedTab.tab_id, tabs: [loadedTab] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  onCleanup(() => controller.dispose())
  await controller.refreshWindowAccess(true)

  const { createRoot } = await import("react-dom/client")
  const KernelBrowserModal = await loadModal()
  const shell = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  shell.className = "terminal-os"
  const inner = shell.appendChild(dom.window.document.createElement("div"))
  inner.className = "shell"
  const container = inner.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(async () => { await act(async () => { root.unmount() }) })

  await act(async () => { root.render(<KernelBrowserModal controller={controller} open embedded />) })
  const address = dom.window.document.querySelector<HTMLInputElement>("input.kernel-browser-omnibox")!
  assert.equal(address.value, "example.com", "shows compact host before focus")

  let selectedValue: string | null = null
  const origSelect = address.select.bind(address)
  address.select = () => {
    selectedValue = address.value
    origSelect()
  }

  await act(async () => {
    address.focus()
    await Promise.resolve()
  })
  assert.equal(address.value, "https://example.com/news", "expands to full URL on focus")
  assert.equal(selectedValue, "https://example.com/news", "selects the full URL so typing replaces it")
  assert.equal(address.selectionStart, 0)
  assert.equal(address.selectionEnd, "https://example.com/news".length)
})
