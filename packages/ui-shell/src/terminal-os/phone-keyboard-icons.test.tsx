// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { computeKeyRects } from "./phone-keyboard/hit-resolver.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("the first phone keyboard layout draws Shift and Backspace without system font fallback", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<><textarea data-prompt-input /><PhoneKeyboardHost enabled /></>))
  await act(async () => { host.querySelector("textarea")!.focus() })
  const checkIcon = (action: string, name: string) => {
    const key = host.querySelector(`[data-phone-keyboard]:not([hidden]) [data-key-action="${action}"]`)
    assert.ok(key, action)
    assert.equal(key.textContent, "", action)
    assert.equal(key.getAttribute("aria-label"), name)
    const shape = key.querySelector("svg path")?.getAttribute("d")
    assert.ok(shape, name)
    return shape
  }
  const shift = checkIcon("shift", "Shift")
  checkIcon("backspace", "Backspace")

  const grid = host.querySelector<HTMLElement>("[data-kbd-grid]")!
  const rect = new window.DOMRect(0, 0, 360, 238)
  grid.getBoundingClientRect = () => rect
  const keys = computeKeyRects("alpha", "en", rect)
  const tap = async (id: string) => {
    const { cx, cy } = keys.find(k => k.key.id === id)!
    await act(async () => {
      for (const type of ["pointerdown", "pointerup"]) {
        grid.dispatchEvent(new window.MouseEvent(type, { clientX: cx, clientY: cy, bubbles: true, cancelable: true }))
      }
    })
  }
  await tap("r0-q")
  let now = 1000
  t.mock.method(Date, "now", () => now)
  await tap("shift")
  assert.equal(checkIcon("shift", "Shift"), shift)
  now += 100
  await tap("shift")
  assert.notEqual(checkIcon("shift", "Caps Lock"), shift)
  await tap("shift")
  assert.equal(checkIcon("shift", "Shift"), shift)
})
