// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { computeKeyRects } from "./hit-resolver.js"
import { phoneKeyboardStyles } from "./keyboard-styles.js"
import PhoneKeyboardHost from "./keyboard-view.js"
import { getLayoutRows } from "./layouts.js"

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

test("Row 2288: Send and other word enter keys use small text, wide span, and horizontal margin", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(
    <>
      <textarea data-prompt-input enterKeyHint="send" />
      <textarea id="plain" />
      <PhoneKeyboardHost enabled initialLang="en" />
    </>,
  ))

  await act(async () => { host.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.focus() })
  const enterKey = host.querySelector<HTMLElement>('[data-phone-keyboard] [data-kind="enter"]')!
  assert.ok(enterKey)
  assert.equal(enterKey.querySelector("small")?.textContent, "Send", "word enter label must use <small> like other word keys")

  // Plain return glyph stays full key size (not wrapped in <small>).
  await act(async () => { host.querySelector<HTMLTextAreaElement>("#plain")!.focus() })
  assert.equal(enterKey.textContent, "↵")
  assert.equal(enterKey.querySelector("small"), null, "return symbol stays at key text size")

  // Layout row 3 stays contiguous across 10 units and gives enter >= 2.0 units (~68px at 360px) for longer languages.
  for (const mode of ["alpha", "symbols", "symbols2"] as const) {
    for (const lang of ["en", "es"] as const) {
      const row3 = getLayoutRows(mode, lang)[3]!
      let cursor = 0
      for (const key of row3) {
        assert.ok(Math.abs(key.col - cursor) < 1e-6, `${mode}/${lang} ${key.id} must be contiguous`)
        cursor += key.span
      }
      assert.ok(Math.abs(cursor - 10) < 1e-6, `${mode}/${lang} row 3 must sum to 10`)
      const enter = row3.find(key => key.action === "enter")!
      assert.ok(enter.span >= 2.0, `${mode}/${lang} enter key must span at least 2.0 units for longer language labels`)
    }
  }

  // Design rules: inline padding via design token, zero font-size rules.
  const enterRule = phoneKeyboardStyles.match(/\.phone-inapp-kbd-key\[data-kind="enter"\]\s*\{[^}]*\}/)
  assert.ok(enterRule)
  assert.match(enterRule[0], /padding:\s*0\s+var\(--density-gap\);/)
  assert.doesNotMatch(phoneKeyboardStyles, /font-size\s*:/)
})
