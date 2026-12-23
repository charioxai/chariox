// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { setBatteryMode } from "./battery-mode.js"
import { leaveMoving } from "./phone-leave.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { terminalOsStyles } from "./styles.js"

/** One closed sheet: the owner calls leaveMoving and then takes the layer out, as React does. */
async function close(mode: "normal" | "saving") {
  setBatteryMode(document, mode)
  const host = document.createElement("div"), layer = document.createElement("div"), next = document.createElement("button")
  layer.innerHTML = '<div aria-modal="true" data-phone-sheet></div>'; host.append(layer, next); document.body.append(host)
  const before = window.matchMedia
  window.matchMedia = ((query: string) => ({ matches: true, media: query })) as typeof window.matchMedia
  Object.assign(layer, { animate: () => ({}) })
  leaveMoving(layer); layer.remove()
  await Promise.resolve(); window.matchMedia = before; setBatteryMode(document, "normal")
  return { host, layer }
}

test("row 1394: a closed phone sheet moves out without taking a touch, and is gone at the end of its movement", async () => {
  const { host, layer } = await close("normal")
  try {
    assert.ok(host.contains(layer), "it goes back for its movement")
    assert.equal(layer.inert, true); assert.equal(layer.getAttribute("aria-hidden"), "true"); assert.equal(layer.dataset.leaving, "")
    assert.equal(host.querySelector("[aria-modal]"), null, "it is no open dialog any more")
    layer.firstElementChild!.dispatchEvent(new window.Event("animationend", { bubbles: true })); assert.ok(host.contains(layer), "the end of a part is not its end")
    layer.dispatchEvent(new window.Event("animationend")); assert.ok(!host.contains(layer))
  } finally { host.remove() }
})

test("row 1394: in the battery saving mode a closed phone sheet is just gone", async () => {
  const { host, layer } = await close("saving")
  assert.ok(!host.contains(layer)); host.remove()
})

test("row 1394: no style holds or outranks the way out of a phone surface", () => {
  const styles = terminalOsStyles.replace(/\/\*[\s\S]*?\*\//g, "")
  for (const [, selector] of styles.matchAll(/([^{}]+)\{[^{}]*animation-play-state:\s*paused[^{}]*\}/g)) assert.doesNotMatch(selector!, /\[inert\](?!:not\(\[data-leaving\]\))(?<!\.desktop-home\[inert\])/, "a surface on its way out is inert, and a paused one stays until the time limit")
  assert.match(phoneShellStyles, /\.terminal-os \.shell \.shell-overlay\.phone-switcher-layer\[data-leaving\] \{[^}]*animation: phone-switcher-leaves/, "the window list has its own way out, stronger than that of the sheets")
})

test("row 1394: every phone sheet has the one shade of the design tokens, starts at the screen's edge and leaves together with its shade", () => {
  assert.match(phoneWorkSheetStyles, /\.shell-overlay\[data-has-phone-sheet="true"\] \{ background: var\(--sheet-shade\); \}/)
  assert.match(phoneWorkSheetStyles, /@starting-style \{ transform: translate3d\(0, 100dvh, 0\); \}/)
  const curve = (name: string) => new RegExp(`animation: ${name} var\\(--move-duration\\) (cubic-bezier\\([^)]*\\))`).exec(phoneWorkSheetStyles)?.[1]
  assert.ok(curve("phone-sheet-leaves")); assert.equal(curve("phone-shade-leaves"), curve("phone-sheet-leaves"))
})
