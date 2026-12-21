// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { promptComposerLayout, promptComposerRows } from "./prompt-composer-layout.js"

test("prompt composer adds one visible row for every content line", () => {
  assert.equal(promptComposerRows({ contentHeight: 18, lineHeight: 18 }), 1)
  assert.equal(promptComposerRows({ contentHeight: 19, lineHeight: 18 }), 2)
  assert.equal(promptComposerRows({ contentHeight: 54, lineHeight: 18 }), 3)
  assert.equal(promptComposerRows({ contentHeight: 72, lineHeight: 18 }), 4)
})

test("prompt composer stops at its top boundary and scrolls only after it", () => {
  assert.deepEqual(promptComposerLayout({ contentHeight: 72, lineHeight: 18, maximumBoxHeight: 722 }), {
    rows: 4,
    visibleRows: 4,
    textHeight: 72,
    boxHeight: 94,
    scrollable: false,
  })
  assert.deepEqual(promptComposerLayout({ contentHeight: 720, lineHeight: 18, maximumBoxHeight: 722 }), {
    rows: 40,
    visibleRows: 38,
    textHeight: 684,
    boxHeight: 706,
    scrollable: true,
  })
})
