// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads the browser's own classes when it loads, which this DOM lacks: it loads first, as outside a page.
import "../screenshot/dom-primitives.js"
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { BAND_SAME_DOCUMENT_MS } from "./band-navigation.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"
import { shownPageOfTab } from "../kernel/mirror-input-page.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true, ResizeObserver: class { observe() {} disconnect() {} },
  addEventListener: window.addEventListener.bind(window), removeEventListener: window.removeEventListener.bind(window) })
window.HTMLElement.prototype.scrollIntoView = () => {}

type FakeTab = { tab_id: string; document_id: string; url: string; title: string; can_go_back: boolean; can_go_forward: boolean; loading?: boolean }

// The desktop window with its own address bar, on a kernel whose answer to an address the test chooses.
async function desktop(t: test.TestContext, answer: () => object, named = true) {
  let tabs: FakeTab[] = [{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false }]
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 600, async send<T>(request: any) {
    const op = request.KernelBrowser?.command.op
    const answered = op === "navigate" ? answer() : {}
    // Chrome names the new address while the old document is still there.
    if (op === "navigate" && named) tabs = tabs.map((tab, index) => index === 0 ? { ...tab, url: "https://slow.example/" } : tab)
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", active_tab_id: "tab-1", tabs, ...answered } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.open("https://example.com/")
  const host = document.createElement("div"), root = createRoot(host)
  host.dataset.roomBrowser = ""; host.tabIndex = -1; document.body.append(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<KernelBrowserModal controller={controller} open suspendSurfaces onClose={() => {}} />))
  const setTabs = async (next: FakeTab[]) => { tabs = next; await act(async () => controller.refreshWindowAccess(true)) }
  return { host, controller, setTabs, press: (label: string) => act(async () => { host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!.click() }) }
}
const sign = (host: HTMLElement) => host.querySelector('[role="progressbar"]')?.getAttribute("aria-label") ?? null

test("a page whose server has not answered yet shows that it is loading, not a failure", async t => {
  const { host, press } = await desktop(t, () => ({ still_loading: true }))
  assert.equal(sign(host), null)
  await press("Reload")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, BAND_SAME_DOCUMENT_MS + 100)) })
  assert.equal(sign(host), "Loading Example")
  assert.equal(host.querySelector('[role="alert"]'), null)
})

test("a real interruption ends the loading sign and is reported", async t => {
  const { host, press } = await desktop(t, () => { throw new BrowserKernelRequestError({ code: "local_transport_error", message: "link lost" }) })
  await press("Reload")
  assert.equal(sign(host), null)
  assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /the connection to the machine was interrupted/)
})

for (const slow of [true, false]) test(`letters typed after an address ${slow ? "wait for a page whose server has not answered yet" : "end with an address that opened no page"}`, async t => {
  // The answer still names the old address in both cases: a slow page can open later, a download opens none.
  const { host } = await desktop(t, () => slow ? { still_loading: true } : {}, false)
  const field = host.querySelector<HTMLInputElement>('input[aria-label="Browser address"]')!
  await act(async () => { field.focus(); field.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })) })
  assert.equal(shownPageOfTab("tab-1").addressed?.reach("doc-1"), slow ? "waits" : undefined)
})

test("row 2691: a tab Chrome still reports as loading shows the tab spinner and loading bar without a notice box, and clears when loading stops", async t => {
  const { host, setTabs } = await desktop(t, () => ({}), false)
  assert.equal(sign(host), null)
  assert.equal(host.querySelector('[data-tab-id="tab-1"] .kernel-browser-tab-loading-spinner'), null)

  // A link click or never-finishing load marks tab.loading in kernel state without toolbar interaction.
  await setTabs([{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false, loading: true }])
  assert.equal(sign(host), "Loading Example")
  assert.notEqual(host.querySelector('[data-tab-id="tab-1"] .kernel-browser-tab-loading-spinner'), null)
  assert.equal(host.querySelector('[data-tab-id="tab-1"]')?.getAttribute("aria-busy"), "true")
  assert.equal(host.querySelector('[role="alert"]'), null)
  assert.equal(host.querySelector(".kernel-browser-notice"), null)

  // Stopping or aborting the load without committing clears both indicators immediately.
  await setTabs([{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false }])
  assert.equal(sign(host), null)
  assert.equal(host.querySelector('[data-tab-id="tab-1"] .kernel-browser-tab-loading-spinner'), null)
  assert.equal(host.querySelector('[data-tab-id="tab-1"]')?.getAttribute("aria-busy"), null)
})

test("row 2691: a submitted address stays in the address box while loading and reverts when Chrome stops without committing", async t => {
  let loading = true
  const { host, setTabs } = await desktop(t, () => ({
    still_loading: true,
    tabs: [{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false, ...(loading ? { loading: true } : {}) }],
  }), false)
  const field = host.querySelector<HTMLInputElement>('input[aria-label="Browser address"]')!
  await act(async () => {
    field.focus()
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, "https://never.example/")
    field.dispatchEvent(new window.Event("input", { bubbles: true }))
    field.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
  })
  assert.equal(field.value, "https://never.example/", "address stays while the new page is still loading")
  assert.equal(sign(host), "Loading Example")

  loading = false
  await setTabs([{ tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false }])
  assert.equal(field.value, "https://example.com/", "address reverts once Chrome stops loading without committing")
  assert.equal(sign(host), null, "loading bar clears immediately when Chrome stops without committing")
})

test("row 2691: background loading tab keeps its tab-strip spinner while an idle tab does not", async t => {
  const { host, setTabs } = await desktop(t, () => ({}), false)
  await setTabs([
    { tab_id: "tab-1", document_id: "doc-1", url: "https://example.com/", title: "Example", can_go_back: false, can_go_forward: false },
    { tab_id: "tab-2", document_id: "doc-2", url: "https://other.example/", title: "Other", can_go_back: false, can_go_forward: false, loading: true },
  ])
  assert.equal(sign(host), null, "idle active tab shows no loading bar")
  assert.equal(host.querySelector('[data-tab-id="tab-1"] .kernel-browser-tab-loading-spinner'), null)
  assert.notEqual(host.querySelector('[data-tab-id="tab-2"] .kernel-browser-tab-loading-spinner'), null)
  assert.equal(host.querySelector('[data-tab-id="tab-2"]')?.getAttribute("aria-busy"), "true")
})
