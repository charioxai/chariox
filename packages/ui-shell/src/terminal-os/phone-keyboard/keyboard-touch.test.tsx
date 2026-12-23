// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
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

test("row 1394: a keyboard above a dialog goes down where it stands and only then goes back to the page", async t => {
  const host = document.createElement("div"), dialog = document.createElement("dialog")
  dialog.setAttribute("open", ""); dialog.setAttribute("aria-modal", "true"); dialog.innerHTML = "<textarea></textarea>"; document.body.append(host, dialog)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); dialog.remove() })
  await act(async () => root.render(<PhoneKeyboardHost enabled initialLang="en" />))
  await act(async () => { dialog.querySelector("textarea")!.focus() })
  const keyboard = dialog.querySelector<HTMLElement>("[data-phone-keyboard]")!
  assert.equal(keyboard.hidden, false); assert.equal(dialog.dataset.phoneKbdOpen, "true")
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await act(async () => { keyboard.querySelector<HTMLElement>("[data-action=kbd-dismiss]")!.click() })
  assert.equal(dialog.querySelector("[data-phone-keyboard]"), keyboard, "the same keys move down"); assert.equal(keyboard.hidden, true)
  assert.equal(dialog.dataset.phoneKbdOpen, undefined, "the dialog has its whole height again at once")
  await act(async () => { t.mock.timers.tick(600) })
  assert.equal(dialog.querySelector("[data-phone-keyboard]"), null); assert.equal(host.querySelector<HTMLElement>("[data-phone-keyboard]")!.hidden, true)

  await act(async () => { dialog.querySelector("textarea")!.blur(); dialog.querySelector("textarea")!.focus() })
  dialog.dataset.leaving = ""
  await act(async () => { dialog.dispatchEvent(new window.Event("close")) })
  assert.equal(dialog.dataset.phoneKbdOpen, "true", "the keyboard leaves with its dialog"); assert.equal(dialog.querySelector<HTMLElement>("[data-phone-keyboard]")!.hidden, true)
  assert.match(phoneKeyboardStyles, /dialog\[data-leaving\]\[data-phone-kbd-open\] > \.phone-inapp-kbd\[hidden\] \{ animation: phone-kbd-leaves/)
  await act(async () => { t.mock.timers.tick(600) })
  assert.equal(dialog.dataset.phoneKbdOpen, undefined); assert.equal(dialog.querySelector("[data-phone-keyboard]"), null)
})
