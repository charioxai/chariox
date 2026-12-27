// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { focusBeyond } from "../kernel-browser/page-key-exit.js"
import { outOfReach } from "./out-of-reach.js"
import { findInTranscript } from "./pane-find.js"
import PhoneSheetControls from "./phone-sheet-controls.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

/** A shell with its dock and an open window, and a sheet of the given kind over them. */
async function openSheet(t: TestContext, kind: "overlay" | "panel") {
  document.body.innerHTML = `<div class="shell">
    <button class="before">Before</button>
    <aside class="dock"><button>Rooms</button></aside>
    <main class="desktop" data-desk-active="true"><div class="scroll"><div class="ap-turn">the words</div></div><textarea></textarea></main>
    ${kind === "overlay" ? '<div class="shell-overlay"><div class="sheet" aria-modal="true"></div></div>' : '<div class="session-flyout-panel sheet"></div>'}
  </div>`
  const part = <E extends HTMLElement>(selector: string) => document.querySelector<E>(selector)!
  const field = part<HTMLTextAreaElement>("textarea")
  field.focus()
  const root = createRoot(part(".sheet"))
  await act(async () => root.render(<PhoneSheetControls back={() => {}} />))
  let open = true
  const close = async () => { if (open) { open = false; await act(async () => root.unmount()) } }
  t.after(async () => { await close(); document.body.innerHTML = "" })
  return { part, field, close }
}

const state = (element: HTMLElement) => ({ inert: Boolean(element.inert), marked: element.hasAttribute("data-under-sheet"), hidden: element.getAttribute("aria-hidden") })
const reachable = { inert: false, marked: false, hidden: null }
const marked = { inert: false, marked: true, hidden: "true" }

test("an overlay's sheet marks what lies under it, without `inert`, and gives it back when it closes", async t => {
  const { part, field, close } = await openSheet(t, "overlay")
  for (const under of [".dock", ".desktop"]) {
    assert.deepEqual(state(part(under)), marked, under)
    assert.ok(part(`${under} > *`).closest(outOfReach), under)
  }
  assert.deepEqual(state(part(".shell-overlay")), reachable)
  assert.notEqual(document.activeElement, field, "a field under the sheet no longer takes the typing")
  await close()
  for (const under of [".dock", ".desktop"]) assert.deepEqual(state(part(under)), reachable, under)
})

test("a sheet without an overlay marks the Desk, which it covers, and keeps the bars around it inert", async t => {
  const { part, close } = await openSheet(t, "panel")
  assert.deepEqual(state(part(".desktop")), marked)
  assert.deepEqual(state(part(".dock")), { inert: true, marked: false, hidden: null })
  await close()
  for (const under of [".dock", ".desktop"]) assert.deepEqual(state(part(under)), reachable, under)
})

test("a Desk left while the sheet was open stays hidden from assistive technology", async t => {
  const { part, close } = await openSheet(t, "overlay")
  part(".desktop").dataset.deskActive = "false"
  await close()
  assert.deepEqual(state(part(".desktop")), { inert: false, marked: false, hidden: "true" })
})

test("a search in a conversation still finds its words while a sheet lies over it", async t => {
  const { part } = await openSheet(t, "overlay")
  assert.equal(findInTranscript(part(".scroll"), "words").length, 1)
})

test("the keyboard does not leave an embedded page for a control under a sheet", async t => {
  const { part } = await openSheet(t, "overlay")
  const frame = document.createElement("iframe")
  part(".shell").append(frame)
  focusBeyond(frame, true)
  assert.equal(document.activeElement?.closest(outOfReach) ?? null, null)
})

test("an approval loses its place above everything while another sheet lies over it", async t => {
  const rule = phoneWorkSheetStyles.match(/([^{}]*passkey-popup-layer[^{}]*)\{\s*z-index: calc\(var\(--z-toast\) \* 8/)?.[1]
  assert.ok(rule, "the rule that puts an approval on top")
  const onTop = rule.replace(/\/\*[\s\S]*?\*\//g, "").trim()
  const layer = (name: string) => `<div class="shell-overlay ${name}"><div class="sheet" aria-modal="true"></div></div>`
  document.body.innerHTML = `<div class="terminal-os"><div class="shell"><main class="desktop"></main>${layer("passkey-popup-layer")}${layer("later")}</div></div>`
  const [approval, later] = [".passkey-popup-layer", ".later"].map(name => createRoot(document.querySelector(`${name} > .sheet`)!))
  const parts = () => [".passkey-popup-layer", ".passkey-popup-layer > .sheet"].map(name => document.querySelector(name)!.matches(onTop))
  t.after(async () => { await act(async () => { later!.unmount(); approval!.unmount() }); document.body.innerHTML = "" })
  await act(async () => approval!.render(<PhoneSheetControls back={() => {}} />))
  assert.deepEqual(parts(), [true, true], "alone it stands above the notices")
  await act(async () => later!.render(<PhoneSheetControls back={() => {}} />))
  assert.deepEqual(parts(), [false, false], "the sheet that opened over it is on top")
  await act(async () => later!.render(null))
  assert.deepEqual(parts(), [true, true], "and it comes back")
})
