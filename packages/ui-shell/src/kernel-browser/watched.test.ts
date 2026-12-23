// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { setPageScreenBlanked } from "../terminal-os/page-screen-blank.js"
import { watchElement } from "./watched.js"

function page() {
  const dom = new JSDOM("<!doctype html><body><div></div></body>", { pretendToBeVisual: true })
  const document = dom.window.document
  let hidden = false
  Object.defineProperty(document, "hidden", { get: () => hidden })
  const hide = (value: boolean) => { hidden = value; document.dispatchEvent(new dom.window.Event("visibilitychange")) }
  return { element: document.querySelector("div")!, hide, close: () => { setPageScreenBlanked(false); dom.window.close() } }
}

test("row 1826: a page's stream rests while the phone's screen is dark, though the document still counts as visible", t => {
  const { element, close } = page()
  t.after(close)
  const seen: boolean[] = [], watched = watchElement(element)
  watched.subscribe(value => seen.push(value))
  assert.equal(watched.value, true)
  setPageScreenBlanked(true)
  assert.equal(watched.value, false)
  setPageScreenBlanked(false)
  assert.equal(watched.value, true)
  assert.deepEqual(seen, [false, true])
  watched.close()
})

test("row 1826: a page opened while the screen is dark starts its stream when the screen comes on", t => {
  const { element, close } = page()
  t.after(close)
  setPageScreenBlanked(true)
  const watched = watchElement(element)
  assert.equal(watched.value, false)
  setPageScreenBlanked(false)
  assert.equal(watched.value, true)
  watched.close()
})

test("row 1826: the shown Tab of a hidden view rests too while the screen is dark", t => {
  const { element, close } = page()
  t.after(close)
  const watched = watchElement(element, { retain: () => true })
  setPageScreenBlanked(true)
  assert.equal(watched.value, false)
  setPageScreenBlanked(false)
  assert.equal(watched.value, true)
  watched.close()
})

test("row 1826: a hidden document stays unwatched when the screen comes on, and a closed watch hears nothing more", t => {
  const { element, hide, close } = page()
  t.after(close)
  const seen: boolean[] = [], watched = watchElement(element)
  watched.subscribe(value => seen.push(value))
  setPageScreenBlanked(true)
  hide(true)
  setPageScreenBlanked(false)
  assert.equal(watched.value, false)
  hide(false)
  assert.equal(watched.value, true)
  watched.close()
  setPageScreenBlanked(true)
  assert.deepEqual(seen, [false, true])
})
