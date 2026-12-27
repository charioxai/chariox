// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import type { Desk, WindowFrame } from "@chariox/terminal-os-model"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { SelectedMachineContext } from "./selected-machine.js"

const screen = { width: 412, height: 870 }
const menuHeight = 200

/** A phone-size page showing the phone bar over `frame`, whose button is at the top of the screen. */
async function phoneBar(
  t: { after: (fn: () => Promise<void>) => void },
  frame?: WindowFrame,
  callbacks?: { readonly onClose?: (id: string) => void; readonly onCloseTab?: (id: string, tab: string) => void },
) {
  const { default: PhoneBar } = await import("./phone-bar.js")
  const placed: Element[] = []
  const before = { matchMedia: window.matchMedia, observer: window.ResizeObserver, innerWidth: window.innerWidth, innerHeight: window.innerHeight, rect: window.HTMLElement.prototype.getBoundingClientRect }
  window.matchMedia = ((query: string) => ({ matches: query.includes("max-width: 700px"), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  Object.assign(window, { innerWidth: screen.width, innerHeight: screen.height, ResizeObserver: class { observe(element: Element) { placed.push(element) } unobserve() {} disconnect() {} } })
  window.HTMLElement.prototype.getBoundingClientRect = function () { return this.matches("button") ? new window.DOMRect(8, 40, 44, 44) : new window.DOMRect(0, 0, 0, 0) }
  Object.defineProperty(window.HTMLElement.prototype, "scrollHeight", { configurable: true, get: () => menuHeight })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    window.HTMLElement.prototype.getBoundingClientRect = before.rect
    delete (window.HTMLElement.prototype as { scrollHeight?: number }).scrollHeight
    Object.assign(window, { matchMedia: before.matchMedia, ResizeObserver: before.observer, innerWidth: before.innerWidth, innerHeight: before.innerHeight })
  })
  const desk = { id: "desk-1", focusedWindowId: frame?.id ?? null, windows: frame ? [frame] : [], tiling: null } as unknown as Desk
  const nothing = () => {}
  await act(async () => { root.render(<SelectedMachineContext.Provider value={{ kernel: null, select: nothing }}><PhoneBar desk={desk} name="Desk 1" {...(frame ? { frame } : {})} usage={null} machine={null} totals={{ working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 }}
    onDesk={nothing} onDesks={nothing} onChoose={nothing} onStart={nothing} onClose={callbacks?.onClose ?? nothing} onCloseTab={callbacks?.onCloseTab ?? nothing} shortcuts={nothing} fullscreen={false} toggleFullscreen={nothing} rooms={{}} /></SelectedMachineContext.Provider>) })
  return async (label: string) => {
    await act(async () => { host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!.click() })
    const menu = host.querySelector<HTMLElement>(".phone-bar-menu")!
    return { menu, followed: placed.includes(menu) }
  }
}

const twoTabs = { id: "window-1", activeTabId: "a", tabs: [{ id: "a", title: "First", kind: "feature", feature: { id: "machines" } }, { id: "b", title: "Second", kind: "feature", feature: { id: "machines" } }] } as unknown as WindowFrame

for (const [label, frame] of [["More window actions", twoTabs], ["More", undefined]] as const) {
  test(`on a phone, "${label}" opens its menu under the button, inside the screen`, async t => {
    const { menu } = await (await phoneBar(t, frame))(label)
    assert.equal(menu.hasAttribute("data-phone-sheet"), false)
    const top = Number.parseFloat(menu.style.top), room = Number.parseFloat(menu.style.maxHeight)
    assert.ok(top >= 84 && top + Math.min(room, menuHeight) <= screen.height, `top ${menu.style.top}, height up to ${menu.style.maxHeight}`)
    assert.ok(menu.contains(document.activeElement), "the first entry has the focus")
  })
}

test("on a phone, the window's tabs still open as a sheet that no control places", async t => {
  const { menu, followed } = await (await phoneBar(t, twoTabs))("Window menu")
  assert.equal(menu.hasAttribute("data-phone-sheet"), true)
  assert.equal(menu.style.top, "")
  assert.equal(followed, false, "a sheet needs no measuring of its control")
})

test("on a phone, the Room menu closes an opened view: the narrow bar has no button for it", async t => {
  const pressed: string[] = []
  const desktop = document.body.appendChild(document.createElement("div"))
  t.after(async () => { desktop.remove() })
  desktop.className = "desktop"
  desktop.innerHTML = `<div data-window-id="window-1"><nav class="inner-panel-tabs">
    <div class="nav-row-action"><button data-room-panel="agents" aria-current="true"><span>Agents</span></button><button class="nav-row-trailing-action" data-room-action="create-agent" aria-label="Create Agent"></button></div>
    <div class="nav-row-action room-view-closable"><button data-room-panel="vault"><span>Vault</span></button><button class="nav-row-trailing-action" data-action="close-room-view" aria-label="Close Vault"></button></div>
    <div class="nav-row-action room-view-closable"><button data-room-panel="history"><span>History</span></button><button class="nav-row-trailing-action" data-action="close-room-view" aria-label="Close History"></button></div></nav></div>`
  desktop.addEventListener("click", event => { pressed.push((event.target as Element).closest("button")!.getAttribute("aria-label") ?? "a view") })
  const room = { id: "window-1", activeTabId: "a", tabs: [{ id: "a", title: "Launch plan", kind: "room", roomId: "room-1" }] } as unknown as WindowFrame
  await phoneBar(t, room)
  await act(async () => { document.querySelector<HTMLButtonElement>("[data-phone-window-menu]")!.click() })
  const rows = () => [...document.querySelectorAll<HTMLButtonElement>(".phone-room-menu-list [role=menuitem]")]
  assert.deepEqual(rows().map(row => row.textContent), ["Agents", "Vault", "Close Vault", "History", "Close History"])
  await act(async () => { rows()[4]!.click() })
  assert.deepEqual(pressed, ["Close History"], "only that view is closed, and nothing is opened")
  assert.equal(rows().length, 0, "the menu closes")
})

test("row 2258: on a phone with multiple open App tabs, More names the front App to close and clearly labels closing all tabs", async t => {
  const closedTabs: Array<[string, string]> = []
  const closedWindows: string[] = []
  const twelveApps = {
    id: "apps-win",
    activeTabId: "sheets",
    tabs: [
      { id: "sheets", title: "Sheets", kind: "app-view" },
      ...Array.from({ length: 11 }, (_, i) => ({ id: `app-${i + 2}`, title: `App ${i + 2}`, kind: "app-view" })),
    ],
  } as unknown as WindowFrame
  const open = await phoneBar(t, twelveApps, {
    onClose: id => closedWindows.push(id),
    onCloseTab: (id, tab) => closedTabs.push([id, tab]),
  })
  const { menu } = await open("More window actions")
  const closeTabBtn = menu.querySelector<HTMLButtonElement>('[data-action="phone-close-tab"]')
  const closeAllBtn = menu.querySelector<HTMLButtonElement>('[data-action="phone-close-window"]')
  assert.ok(closeTabBtn && closeAllBtn, "both close current and close all entries exist")
  assert.equal(closeTabBtn.textContent, "Close Sheets")
  assert.equal(closeAllBtn.textContent, "Close all 12 tabs")
  assert.notEqual(closeAllBtn.textContent, "Close window", "multi-tab phone menu must not disguise closing 12 tabs as 'Close window'")

  await act(async () => { closeTabBtn.click() })
  assert.deepEqual(closedTabs, [["apps-win", "sheets"]])
  assert.deepEqual(closedWindows, [])

  const { menu: menu2 } = await open("More window actions")
  await act(async () => { menu2.querySelector<HTMLButtonElement>('[data-action="phone-close-window"]')!.click() })
  assert.deepEqual(closedWindows, ["apps-win"])

  // Single-tab window shows one clear entry closing the front App.
  const singleClosed: string[] = []
  const singleApp = { id: "solo-win", activeTabId: "sheets", tabs: [{ id: "sheets", title: "Sheets", kind: "app-view" }] } as unknown as WindowFrame
  const openSingle = await phoneBar(t, singleApp, { onClose: id => singleClosed.push(id) })
  const { menu: soloMenu } = await openSingle("More window actions")
  assert.equal(soloMenu.querySelector('[data-action="phone-close-tab"]'), null)
  const soloClose = soloMenu.querySelector<HTMLButtonElement>('[data-action="phone-close-window"]')
  assert.equal(soloClose?.textContent, "Close Sheets")
  await act(async () => { soloClose!.click() })
  assert.deepEqual(singleClosed, ["solo-win"])
})

test("row 2261: a workflow named 'New workflow' keeps its title in the phone bar, while an empty unnamed workflow shows 'Workflow'", async t => {
  const named = {
    id: "wf-named",
    activeTabId: "t1",
    tabs: [{ id: "t1", title: "New workflow", kind: "workflow", roomId: "room-1", workflowId: "wf-123" }],
  } as unknown as WindowFrame
  await phoneBar(t, named)
  const namedBtn = document.querySelector<HTMLButtonElement>(".phone-window-title")!
  assert.equal(namedBtn.querySelector("strong")?.textContent, "New workflow")
  assert.equal(namedBtn.getAttribute("aria-label"), "New workflow, all windows and Desk")
  document.querySelector(".phone-bar-host")?.parentElement?.remove()

  const empty = {
    id: "wf-empty",
    activeTabId: "t2",
    tabs: [{ id: "t2", title: "New workflow", kind: "workflow" }],
  } as unknown as WindowFrame
  await phoneBar(t, empty)
  const emptyButtons = [...document.querySelectorAll<HTMLButtonElement>(".phone-window-title")]
  const emptyBtn = emptyButtons.at(-1)!
  assert.equal(emptyBtn.querySelector("strong")?.textContent, "Workflow")
  assert.equal(emptyBtn.getAttribute("aria-label"), "Workflow, all windows and Desk")
})
