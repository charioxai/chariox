// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads the browser's own classes when it loads, which this DOM lacks: it loads first, as outside a page.
import "../screenshot/dom-primitives.js"
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"
import { loadPhoneSheetControls } from "../terminal-os/phone-sheet.js"

Object.assign(globalThis, {
  IS_REACT_ACT_ENVIRONMENT: true,
  ResizeObserver: class { observe() {} disconnect() {} },
  addEventListener: window.addEventListener.bind(window),
  removeEventListener: window.removeEventListener.bind(window),
})
window.HTMLElement.prototype.scrollIntoView = () => {}
// Reflect HTML's boolean inert property to the [inert] attribute as real browsers do (JSDOM lacks it).
if (!Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "inert")) {
  Object.defineProperty(window.HTMLElement.prototype, "inert", {
    configurable: true,
    get() { return (this as HTMLElement).hasAttribute("inert") },
    set(value: boolean) {
      if (value) (this as HTMLElement).setAttribute("inert", "")
      else (this as HTMLElement).removeAttribute("inert")
    },
  })
}

const nativeInputValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!

const sleep = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))

/** Simulate typing one character into whichever element currently has focus. */
async function typeIntoFocused(char: string) {
  await act(async () => {
    const active = document.activeElement
    if (!(active instanceof window.HTMLInputElement)) return
    const start = active.selectionStart ?? active.value.length
    const end = active.selectionEnd ?? active.value.length
    const next = active.value.slice(0, start) + char + active.value.slice(end)
    nativeInputValue.call(active, next)
    active.setSelectionRange(start + char.length, start + char.length)
    active.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
}

async function mountBrowser(t: test.TestContext, { phone, phoneShell = false, openDelayMs }: { phone: boolean; phoneShell?: boolean; openDelayMs: number }) {
  if (phoneShell) await loadPhoneSheetControls()
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: phone && query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  let nextId = 1
  let tabs = [{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false }]
  let activeTabId = "tab-1"
  const navigated: Array<{ tabId: string; url: string }> = []
  let openCalls = 0
  let openSettled = Promise.resolve()

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 600,
    async send<T>(request: any) {
      const cmd = request.KernelBrowser?.command
      const op = cmd?.op
      if (op === "open") {
        openCalls++
        if (openCalls > 1) {
          let finish!: () => void
          openSettled = new Promise<void>(resolve => { finish = resolve })
          await sleep(openDelayMs)
          const id = `tab-${++nextId}`
          tabs = [...tabs, { tab_id: id, document_id: `doc-${nextId}`, url: cmd.url ?? "https://www.google.com/", title: "Google", can_go_back: false, can_go_forward: false }]
          activeTabId = id
          finish()
        }
      } else if (op === "navigate") {
        navigated.push({ tabId: cmd.tab_id, url: cmd.url })
        tabs = tabs.map(tab => tab.tab_id === cmd.tab_id ? { ...tab, url: cmd.url, document_id: `doc-nav-${navigated.length}` } : tab)
      }
      return { KernelBrowser: { result: { generation: 1, tab_id: activeTabId, active_tab_id: activeTabId, tabs } } } as T
    },
  }

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.open("https://example.com/")
  let container: HTMLElement
  let controls: HTMLElement | null = null
  const host = document.createElement("div")
  host.dataset.roomBrowser = ""
  host.tabIndex = -1
  if (phoneShell) {
    const outer = document.createElement("div")
    outer.className = "terminal-os"
    const shell = document.createElement("div")
    shell.className = "shell"
    const barHost = document.createElement("div")
    barHost.className = "phone-bar-host"
    controls = document.createElement("div")
    controls.className = "phone-controls"
    barHost.append(controls)
    const main = document.createElement("div")
    main.className = "terminal-main"
    main.append(host)
    shell.append(barHost, main)
    outer.append(shell)
    document.body.append(outer)
    container = outer
  } else {
    document.body.append(host)
    container = host
  }
  const root = createRoot(host)

  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
    window.matchMedia = prevMatchMedia
  })

  await act(async () => {
    root.render(<KernelBrowserModal controller={controller} open embedded={phone} suspendSurfaces onClose={() => {}} />)
  })

  const queryScope = () => controls ?? host
  const address = () => queryScope().querySelector<HTMLInputElement>('input[aria-label="Browser address"]')
  const clickNewTab = async () => {
    let focusedAtPress = false
    let valueAtPress = ""
    if (phone) {
      await act(async () => { queryScope().querySelector<HTMLButtonElement>("[data-phone-browser-tabs]")!.click() })
      // Let MutationObserver observe PhoneSheetControls' coverBackground() inert attribute on shell siblings.
      await act(async () => { await sleep(0) })
      if (phoneShell) assert.equal(address(), null, "opening Tabs sheet in phone shell marks background inert and unmounts .phone-controls portal")
      const btn = document.body.querySelector<HTMLButtonElement>(".phone-browser-new-tab")!
      await act(async () => {
        btn.click()
        const field = address()
        focusedAtPress = field !== null && document.activeElement === field
        valueAtPress = field?.value ?? ""
      })
    } else {
      const btn = host.querySelector<HTMLButtonElement>('button[aria-label="New tab"]')!
      await act(async () => {
        btn.click()
        const field = address()
        focusedAtPress = field !== null && document.activeElement === field
        valueAtPress = field?.value ?? ""
      })
    }
    return { focusedAtPress, valueAtPress }
  }
  const pressEnter = async () => {
    await act(async () => {
      address()!.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    })
  }
  const waitOpen = async () => {
    await act(async () => {
      await openSettled
      await sleep(10)
    })
  }

  return { host, controls, address, clickNewTab, pressEnter, waitOpen, navigated }
}

for (const mode of [
  { label: "desktop", phone: false, phoneShell: false },
  { label: "phone inline", phone: true, phoneShell: false },
  { label: "phone shell portal", phone: true, phoneShell: true },
]) {
  for (const openDelayMs of [0, 150, 600]) {
    test(`row 2465 (${mode.label}, open ${openDelayMs} ms): New tab focuses empty address field at press so immediate typing keeps every letter`, async t => {
      const { controls, address, clickNewTab, pressEnter, waitOpen, navigated } = await mountBrowser(t, { phone: mode.phone, phoneShell: mode.phoneShell, openDelayMs })
      if (mode.phoneShell) assert.equal(controls?.contains(address()), true, "address field must portal into .phone-controls")

      const { focusedAtPress, valueAtPress } = await clickNewTab()

      // Synchronously at the press (0 ms, before the machine answers open()): cursor is in the empty address field.
      assert.equal(focusedAtPress, true, `address field must have focus at New tab press (got ${document.activeElement?.tagName})`)
      assert.equal(valueAtPress, "", "address field must be empty at New tab press")
      assert.equal(document.activeElement === address(), true, "address field must remain focused after New tab press")

      // Type first half immediately (before open() resolves), then let open() settle, then type the rest.
      for (const ch of "duckduck") {
        await typeIntoFocused(ch)
        await Promise.resolve()
      }
      await waitOpen()
      for (const ch of "go.com") {
        await typeIntoFocused(ch)
      }

      assert.equal(address()?.value, "duckduckgo.com", "typed letters must not be dropped or overwritten when open() resolves")
      await pressEnter()
      await act(async () => { await sleep(20) })
      assert.deepEqual(navigated, [{ tabId: "tab-2", url: "https://duckduckgo.com" }])
    })
  }
}

test("row 2465: Enter pressed before slow open() (600 ms) navigates the new tab and does not steal focus back", async t => {
  const { host, address, clickNewTab, pressEnter, waitOpen, navigated } = await mountBrowser(t, { phone: false, openDelayMs: 600 })

  const { focusedAtPress } = await clickNewTab()
  assert.equal(focusedAtPress, true)
  for (const ch of "duckduckgo.com") await typeIntoFocused(ch)
  await pressEnter()

  assert.equal(document.activeElement === host, true, "Enter hands focus to the browser host")
  await waitOpen()
  await act(async () => { await sleep(20) })

  assert.deepEqual(navigated, [{ tabId: "tab-2", url: "https://duckduckgo.com" }])
  assert.equal(document.activeElement === host, true, "resolving open() must not steal focus back from the page to the address field")
})

test("row 2465: idle New tab on desktop still selects the new tab's address when open() resolves", async t => {
  const { address, clickNewTab, waitOpen } = await mountBrowser(t, { phone: false, openDelayMs: 150 })

  const { focusedAtPress, valueAtPress } = await clickNewTab()
  assert.equal(focusedAtPress, true)
  assert.equal(valueAtPress, "")

  await waitOpen()
  assert.equal(document.activeElement === address(), true)
  assert.equal(address()!.value, "https://www.google.com/")
  assert.equal(address()!.selectionStart, 0)
  assert.equal(address()!.selectionEnd, "https://www.google.com/".length)
})

for (const mode of [
  { label: "desktop", phone: false, phoneShell: false },
  { label: "phone shell portal", phone: true, phoneShell: true },
]) {
  test(`row 2465 (${mode.label}): blurring or cancelling the address field before slow open() (600 ms) resolves does not steal focus back`, async t => {
    const { controls, address, clickNewTab, waitOpen } = await mountBrowser(t, { phone: mode.phone, phoneShell: mode.phoneShell, openDelayMs: 600 })

    const { focusedAtPress } = await clickNewTab()
    assert.equal(focusedAtPress, true)
    if (mode.phone) {
      const cancel = (controls ?? document.body).querySelector<HTMLButtonElement>('button[aria-label="Cancel address editing"]')!
      await act(async () => { cancel.click() })
    } else {
      await act(async () => { address()!.blur() })
    }
    assert.equal(document.activeElement === address(), false)

    await waitOpen()
    assert.equal(document.activeElement === address(), false, "resolving open() must not pull focus back after user blurred or cancelled")
    if (mode.phone) {
      assert.equal(address()?.closest("form")?.hasAttribute("data-editing"), false, "phone URL editor must stay closed after Cancel")
    }
  })
}

test("row 2465: Ctrl+T on phone while address field is already focused keeps editing open and empty for immediate typing", async t => {
  const { host, address, pressEnter, waitOpen, navigated } = await mountBrowser(t, { phone: true, phoneShell: true, openDelayMs: 150 })

  await act(async () => { address()!.focus() })
  assert.equal(document.activeElement === address(), true)

  await act(async () => {
    host.querySelector("section")!.dispatchEvent(new window.KeyboardEvent("keydown", { key: "t", ctrlKey: true, bubbles: true, cancelable: true }))
  })
  assert.equal(document.activeElement === address(), true)
  assert.equal(address()!.value, "")
  assert.equal(address()!.closest("form")?.hasAttribute("data-editing"), true)

  for (const ch of "duckduckgo.com") await typeIntoFocused(ch)
  await waitOpen()
  assert.equal(address()!.value, "duckduckgo.com")
  await pressEnter()
  await act(async () => { await sleep(20) })
  assert.deepEqual(navigated, [{ tabId: "tab-2", url: "https://duckduckgo.com" }])
})
