// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { mirrorSelectionClick } from "./mirror-wheel-guard.js"

test("mirrorSelectionClick ignores slotted text/elements inside shadow interactive controls", () => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>")
  try {
    const doc = dom.window.document
    const host = doc.createElement("fancy-btn")
    const label = doc.createElement("span")
    const text = doc.createTextNode("Buy")
    label.append(text)
    host.append(label)
    doc.body.append(host)

    const sr = host.attachShadow({ mode: "open" })
    const btn = doc.createElement("button")
    const slot = doc.createElement("slot")
    btn.append(slot)
    sr.append(btn)
    Object.defineProperty(label, "assignedSlot", { configurable: true, get: () => slot })
    Object.defineProperty(text, "assignedSlot", { configurable: true, get: () => slot })

    const range = doc.createRange()
    range.selectNodeContents(label)
    const sel = doc.getSelection()!
    sel.removeAllRanges()
    sel.addRange(range)

    assert.equal(mirrorSelectionClick(doc, label), false)
    assert.equal(mirrorSelectionClick(doc, text), false)
    assert.equal(mirrorSelectionClick(doc, btn), false)
  } finally {
    dom.window.close()
  }
})

test("mirrorSelectionClick detects selection inside a non-interactive shadow root via flat containment", () => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>")
  try {
    const doc = dom.window.document
    const host = doc.createElement("article-card")
    doc.body.append(host)
    const sr = host.attachShadow({ mode: "open" })
    const para = doc.createElement("p")
    const text = doc.createTextNode("Selected shadow text")
    para.append(text)
    sr.append(para)

    Object.defineProperty(doc, "getSelection", {
      configurable: true,
      value: () => ({ isCollapsed: false, anchorNode: text, focusNode: text }),
    })

    assert.equal(mirrorSelectionClick(doc, host), true)
    assert.equal(mirrorSelectionClick(doc, para), true)
  } finally {
    dom.window.close()
  }
})
