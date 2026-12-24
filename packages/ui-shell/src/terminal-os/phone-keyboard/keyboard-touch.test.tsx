// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { CallScreen } from "../programs/phone/call-layer.js"
import { computeKeyRects } from "./hit-resolver.js"
import { phoneKeyboardStyles } from "./keyboard-styles.js"
import PhoneKeyboardHost from "./keyboard-view.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("an accent key reads geometry before changing its press state and resolves at release", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<><textarea data-prompt-input /><PhoneKeyboardHost enabled initialLang="en" /></>))
  const field = host.querySelector("textarea")!
  await act(async () => { field.focus() })

  const grid = host.querySelector<HTMLElement>("[data-kbd-grid]")!
  const rect = new window.DOMRect(0, 0, 360, 238)
  const pressedAtRead: boolean[] = []
  grid.getBoundingClientRect = () => {
    pressedAtRead.push(!!grid.querySelector("[data-pressed]"))
    return rect
  }
  const keys = computeKeyRects("alpha", "en", rect)
  for (const [type, letter] of [["pointerdown", "e"], ["pointerup", "t"]] as const) {
    const { cx, cy } = keys.find(k => k.key.value === letter)!
    await act(async () => {
      grid.dispatchEvent(new window.MouseEvent(type, { clientX: cx, clientY: cy, bubbles: true, cancelable: true }))
    })
  }
  assert.equal(field.value.toLowerCase(), "t")
  assert.equal(grid.querySelector("[data-pressed]"), null)
  // Cached grid geometry reads layout once before styling on first tap and reuses it on release and subsequent taps.
  assert.deepEqual(pressedAtRead, [false])
  for (const [type, letter] of [["pointerdown", "h"], ["pointerup", "h"]] as const) {
    const { cx, cy } = keys.find(k => k.key.value === letter)!
    await act(async () => {
      grid.dispatchEvent(new window.MouseEvent(type, { clientX: cx, clientY: cy, bubbles: true, cancelable: true }))
    })
  }
  assert.equal(field.value.toLowerCase(), "th")
  assert.deepEqual(pressedAtRead, [false])
})

test("1365 Wave 10: control keys (backspace, shift, symbols, alpha) and touch dismiss commit on pointerdown without double-firing on pointerup/click", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<><textarea data-prompt-input defaultValue="ab" /><PhoneKeyboardHost enabled initialLang="en" /></>))
  const field = host.querySelector("textarea")!
  field.setSelectionRange(2, 2)
  await act(async () => { field.focus() })

  const kbd = host.querySelector<HTMLElement>("[data-phone-keyboard]")!
  const grid = host.querySelector<HTMLElement>("[data-kbd-grid]")!
  const rect = new window.DOMRect(0, 0, 360, 238)
  grid.getBoundingClientRect = () => rect
  const alphaKeys = computeKeyRects("alpha", "en", rect)
  const fireGrid = async (type: string, cx: number, cy: number) => {
    await act(async () => {
      grid.dispatchEvent(new window.MouseEvent(type, { clientX: cx, clientY: cy, bubbles: true, cancelable: true }))
    })
  }

  // Backspace commits on pointerdown and does not delete a second character on pointerup.
  const bksp = alphaKeys.find(k => k.key.action === "backspace")!
  await fireGrid("pointerdown", bksp.cx, bksp.cy)
  assert.equal(field.value, "a")
  await fireGrid("pointerup", bksp.cx, bksp.cy)
  assert.equal(field.value, "a")

  // Symbols toggle commits on pointerdown and stays in symbols mode on pointerup.
  const sym = alphaKeys.find(k => k.key.action === "mode-symbols")!
  await fireGrid("pointerdown", sym.cx, sym.cy)
  assert.equal(kbd.getAttribute("data-kbd-mode"), "symbols")
  await fireGrid("pointerup", sym.cx, sym.cy)
  assert.equal(kbd.getAttribute("data-kbd-mode"), "symbols")

  // Dismiss button commits immediately on touch pointerdown and ignores follow-up synthetic click.
  const dismiss = host.querySelector<HTMLButtonElement>('[data-action="kbd-dismiss"]')!
  const down = new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true })
  Object.defineProperty(down, "pointerType", { value: "touch" })
  await act(async () => { dismiss.dispatchEvent(down) })
  assert.equal(kbd.hidden, true)
  await act(async () => { dismiss.click() })
  assert.equal(kbd.hidden, true)
})

test("row 2287: a call screen makes room for the keyboard, and a press on its buttons does not close it", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  // The test page has no modal dialogs.
  const dialog = window.HTMLDialogElement.prototype, { showModal, close } = dialog
  dialog.showModal = function () { this.setAttribute("open", "") }
  dialog.close = function () { this.removeAttribute("open") }
  t.after(async () => { await act(async () => root.unmount()); host.remove(); Object.assign(dialog, { showModal, close }) })
  await act(async () => root.render(<><CallScreen aria-modal="true"><input type="text" /><button type="button">Answer</button><p>Ada</p></CallScreen><PhoneKeyboardHost enabled initialLang="en" /></>))
  const call = document.querySelector<HTMLDialogElement>("dialog.call-layer")!
  const press = (target: Element) => {
    const event = new window.MouseEvent("mousedown", { bubbles: true, cancelable: true })
    target.dispatchEvent(event)
    return event.defaultPrevented
  }
  const button = call.querySelector("button")!
  assert.ok(!press(button), "without the keyboard a press is as everywhere")
  await act(async () => { call.querySelector("input")!.focus() })
  assert.equal(call.dataset.phoneKbdOpen, "true")
  assert.ok(press(button), "the field keeps the focus, so the buttons stay under the finger")
  assert.ok(!press(call.querySelector("p")!), "a press beside the buttons still closes the keyboard")
  assert.match(phoneKeyboardStyles, /dialog\.call-layer\[data-phone-kbd-open="true"\]\[open\] \{[^}]*padding-bottom:/)
})
