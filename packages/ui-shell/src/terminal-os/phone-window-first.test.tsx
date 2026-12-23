// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ComponentProps } from "react"
import { createRoot } from "react-dom/client"
import { PhoneWindowSwitcher } from "./phone-window-switcher.js"

test("row 1394: a list whose window was chosen frees the screen at once, copies nothing again and goes without a movement", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const before = { matchMedia: window.matchMedia, requestAnimationFrame: window.requestAnimationFrame, cancelAnimationFrame: window.cancelAnimationFrame }
  Object.assign(window, { requestAnimationFrame: (frame: () => void) => setTimeout(frame, 16), cancelAnimationFrame: clearTimeout })
  window.matchMedia = ((query: string) => ({ matches: query.includes("no-preference") || query.includes("max-width"), addEventListener() {}, removeEventListener() {} })) as never
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><main class="desktop"><section data-window-id="b"><div class="window-body"><p>page</p></div></section></main><div class="prompt-bar"></div><div></div></div>`
  document.body.append(host)
  const root = createRoot(host.querySelector(".shell")!.lastElementChild!), chosen: string[] = []
  type Props = ComponentProps<typeof PhoneWindowSwitcher>
  const windows = ["a", "b"].map(id => ({ id, title: id, kind: "feature" as const, feature: { id: "settings" }, minimized: true }))
  const show = (desk: object, leaving = false) => act(async () => root.render(<PhoneWindowSwitcher desk={desk as Props["desk"]} leaving={leaving} name="Desk" onDesk={() => {}} onChoose={id => chosen.push(id)}
    closeWindow={() => {}} dismiss={() => {}} start={() => {}} totals={{ working: 0, waiting: 0, unread: 0, total: 0 } as never} status={() => undefined} />))
  const cards = () => [...host.querySelectorAll<HTMLElement>("[data-phone-card]")], bar = host.querySelector<HTMLElement>(".prompt-bar")!
  try {
    await show({ id: "d", name: "Desk", focusedWindowId: null, windows, splits: [] })
    const before = cards(), layer = host.querySelector<HTMLElement>(".phone-switcher-layer")!
    assert.equal(before.length, 2)
    assert.equal(bar.dataset.phoneSwitcher, "true")
    const page = host.querySelector(".window-body p")!, copy = () => before[1]!.querySelector("[data-preview-window] p")?.textContent
    for (let i = 0; i < 60; i++) await act(async () => { t.mock.timers.tick(16) })
    assert.equal(copy(), "page")
    await act(async () => { page.textContent = "changed" })
    assert.equal(copy(), "changed", "an open list follows its windows")
    await act(async () => { before[1]!.querySelector<HTMLButtonElement>(".phone-card-open")!.click() })
    await act(async () => { t.mock.timers.tick(140) })
    assert.deepEqual(chosen, ["b"])
    await show({ id: "d", name: "Desk", focusedWindowId: "b", windows: [{ ...windows[1], minimized: false }], splits: [] }, true)
    assert.deepEqual(cards(), before, "it stays as it was")
    await act(async () => { page.textContent = "built again" })
    assert.equal(copy(), "changed", "the page that is being built is not copied along with it")
    assert.equal(bar.dataset.phoneSwitcher, undefined, "the input bar comes in with the window")
    assert.equal(Boolean(bar.inert), false)
    assert.deepEqual([layer.style.opacity, layer.style.pointerEvents], ["0", "none"], "a touch reaches the window")
    await act(async () => root.unmount())
    assert.equal(host.querySelector(".phone-switcher-layer"), null)
  } finally {
    host.remove()
    Object.assign(window, before)
    t.mock.timers.reset()
  }
})
