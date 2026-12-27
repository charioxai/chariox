// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { prototypeStyles } from "./prototype-styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { roomViewStyles } from "./room-view-styles.js"
import { workflowWorkbenchStyles } from "./workflows/workflow-workbench-styles.js"

test("row 2648: shell, room view, and workflow styles use theme font and overlay shade tokens", () => {
  for (const [name, sheet] of [
    ["prototypeStyles", prototypeStyles],
    ["roomViewStyles", roomViewStyles],
    ["workflowWorkbenchStyles", workflowWorkbenchStyles],
  ] as const) {
    assert.doesNotMatch(sheet, /font-family:\s*"Instrument Sans"/, `${name} must use var(--ui-font) instead of hardcoded Instrument Sans`)
    assert.doesNotMatch(sheet, /font-family:\s*"Newsreader"/, `${name} must use var(--serif-font) instead of hardcoded Newsreader`)
    assert.doesNotMatch(sheet, /font-family:\s*"SFMono-Regular"/, `${name} must use var(--mono-font) instead of hardcoded SFMono-Regular`)
    assert.doesNotMatch(sheet, /rgba\(\s*29\s*,\s*25\s*,\s*22\s*,\s*\.?38\s*\)/, `${name} must use var(--sheet-shade) instead of hardcoded rgba(29,25,22,.38)`)
  }
  assert.match(prototypeStyles, /\.shell-overlay\s*\{[^}]*background:\s*var\(--sheet-shade\)/)
  assert.match(prototypeStyles, /\.terminal-os\s+\.avatar\s*\{[^}]*font-family:\s*var\(--serif-font\)/)
  assert.match(roomViewStyles, /font-family:\s*var\(--mono-font\)/)
  assert.match(workflowWorkbenchStyles, /font-family:\s*var\(--mono-font\)/)
})

test("row 2648: phone type scale excludes .placeholder-view h2 from 24 px titleLarge so empty Settings views match other empty pages", () => {
  assert.match(
    phoneTypeStyles,
    /h2:not\([^)]*\.placeholder-view[^)]*\)/,
    "phoneTypeStyles excludes .placeholder-view h2 from the 24 px titleLarge rule",
  )
})
