import assert from "node:assert/strict"
import test from "node:test"

import {
  clampScrollTop,
  computeAnchoredScrollTop,
  computeCollapsedHistoryScrollTop,
  computePrependedHistoryScrollTop,
  findTurnPromptScrollTarget,
} from "./history-viewport.js"
import { keybindFromEvent, parseKeybinds } from "./keybind.js"
import { applyEditKey, cleanPastedText, insertText, typedText } from "./text-edit-buffer.js"
import { renderTranscriptMath, texToUnicode } from "./transcript-math.js"

test("transcript-math bounds nesting depth and blocks prototype key lookups", () => {
  const deep = "{".repeat(500) + "x" + "}".repeat(500)
  assert.equal(texToUnicode(deep), null)
  assert.equal(renderTranscriptMath(`$${deep}$`), `$${deep}$`)

  assert.equal(texToUnicode("\\toString"), null)
  assert.equal(texToUnicode("\\constructor"), null)
  assert.equal(texToUnicode("\\mathbb{toString}"), "toString")
  assert.equal(renderTranscriptMath("$\\toString$"), "$\\toString$")
})

test("keybind guards out-of-range baseCode and skips blank comma segments", () => {
  for (const badCode of [0x110000, Number.NaN, Number.POSITIVE_INFINITY, 1.5]) {
    assert.equal(keybindFromEvent({ name: "T", ctrl: true, baseCode: badCode }).name, "t")
  }
  const bindings = parseKeybinds("ctrl+t, , ,meta+k,")
  assert.equal(bindings.length, 2)
  assert.equal(bindings[0]?.name, "t")
  assert.equal(bindings[1]?.name, "k")
})

test("history-viewport resists NaN and non-finite coordinates", () => {
  assert.equal(clampScrollTop(Number.NaN, 300, 80), 0)
  assert.equal(clampScrollTop(50, Number.NaN, 80), 0)
  assert.equal(computeAnchoredScrollTop(Number.NaN, 20, 300, 80), null)
  assert.equal(computeAnchoredScrollTop(10, Number.POSITIVE_INFINITY, 300, 80), null)
  assert.equal(computePrependedHistoryScrollTop(Number.NaN, 100, 200, 80), 100)
  assert.equal(computeCollapsedHistoryScrollTop(Number.NaN, 200, 100, 80), 0)
  assert.equal(findTurnPromptScrollTarget([Number.NaN, 10, 40], Number.NaN, "next"), 40)
  assert.equal(findTurnPromptScrollTarget([Number.NaN], 0, "next"), null)
})

test("text-edit-buffer strips C1 controls, clamps invalid cursors, and preserves lone high surrogates", () => {
  assert.equal(cleanPastedText("a\u009b31mb", false), "a31mb")
  assert.equal(typedText({ name: "x", sequence: "\u009b" }), "")

  // Lone high surrogate followed by 'a': delete removes only the lone surrogate, keeping 'a'
  const loneHigh = "\ud83da"
  assert.deepEqual(applyEditKey({ text: loneHigh, cursor: 0 }, { name: "delete" }, true), { text: "a", cursor: 0 })
  assert.deepEqual(applyEditKey({ text: loneHigh, cursor: 0 }, { name: "right" }, true), { text: loneHigh, cursor: 1 })

  // Valid surrogate pair still deletes as one unit
  assert.deepEqual(applyEditKey({ text: "😀a", cursor: 0 }, { name: "delete" }, true), { text: "a", cursor: 0 })

  // Out-of-range / NaN cursors clamp cleanly
  assert.deepEqual(insertText({ text: "ab", cursor: -5 }, "X"), { text: "Xab", cursor: 1 })
  assert.deepEqual(insertText({ text: "ab", cursor: Number.NaN }, "X"), { text: "Xab", cursor: 1 })
  assert.deepEqual(insertText({ text: "ab", cursor: 999 }, "X"), { text: "abX", cursor: 3 })
})
