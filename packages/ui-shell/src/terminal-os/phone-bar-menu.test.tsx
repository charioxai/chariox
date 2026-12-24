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
async function phoneBar(t: { after: (fn: () => Promise<void>) => void }, frame?: WindowFrame) {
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
    onDesk={nothing} onDesks={nothing} onChoose={nothing} onStart={nothing} onClose={nothing} onCloseTab={nothing} shortcuts={nothing} fullscreen={false} toggleFullscreen={nothing} rooms={{}} /></SelectedMachineContext.Provider>) })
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

test("row 1394: the window list goes only after the chosen window has come in, and can be opened again before that", async t => {
  // The chosen window, with a page of its own that can go back.
  const shown = document.body.appendChild(document.createElement("div"))
  shown.innerHTML = `<div class="desktop"><section data-window-id="window-1"><button data-phone-page-back>Back</button></section></div>`
  t.after(() => shown.remove())
  let wentBack = 0
  shown.querySelector("button")!.addEventListener("click", () => { wentBack++ })
  const escape = () => act(async () => { document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })) })
  await phoneBar(t, twoTabs)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const frames = { requestAnimationFrame: window.requestAnimationFrame, cancelAnimationFrame: window.cancelAnimationFrame }
  Object.assign(window, { requestAnimationFrame: (frame: () => void) => setTimeout(frame, 16), cancelAnimationFrame: clearTimeout })
  t.after(() => { Object.assign(window, frames); t.mock.timers.reset() })
  const list = () => document.querySelector<HTMLElement>(".phone-switcher-layer"), wait = (ms: number) => act(async () => { t.mock.timers.tick(ms) })
  const open = () => act(async () => { document.querySelector<HTMLButtonElement>("[data-action='window-switcher']")!.click() })
  const choose = () => act(async () => { document.querySelector<HTMLButtonElement>(".phone-card-open")!.click() })
  await open()
  const first = list()
  assert.ok(first)
  await choose()
  assert.equal(list(), first)
  assert.equal(first.style.opacity, "0", "not seen any more")
  assert.equal(document.querySelector(".phone-controls")!.hasAttribute("inert"), false, "the window's own controls answer at once")
  await escape()
  assert.equal(wentBack, 1, "Escape goes back in the chosen window at once")
  await wait(1_199)
  assert.equal(list(), first, "still there while the window and its page come in")
  await wait(1)
  assert.equal(list(), null)
  await open()
  const second = list()
  await choose()
  await open()
  const third = list()
  assert.notEqual(third, second, "a new list, not the one that is leaving")
  assert.equal(third!.style.opacity, "")
  await wait(1_300)
  assert.equal(list(), third, "and it stays")
})
