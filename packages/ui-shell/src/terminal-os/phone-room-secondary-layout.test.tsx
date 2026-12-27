// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { roomViewStyles } from "./room-view-styles.js"

function extractMediaBlock(css: string, header: string): string {
  const start = css.indexOf(header)
  assert.notEqual(start, -1, `expected ${header} block in roomViewStyles`)
  const open = css.indexOf("{", start)
  assert.notEqual(open, -1, `expected opening brace for ${header}`)
  let depth = 0
  for (let i = open; i < css.length; i += 1) {
    if (css[i] === "{") depth += 1
    else if (css[i] === "}") {
      depth -= 1
      if (depth === 0) return css.slice(start, i + 1)
    }
  }
  assert.fail(`unclosed ${header} block`)
}

test("phone Room layout shows only the focused pane when any secondary view is open", () => {
  const phoneBlock = extractMediaBlock(roomViewStyles, "@media (max-width: 700px)")

  assert.match(
    phoneBlock,
    /\.room-views-layout\.has-secondary:not\(\.secondary-fullscreen\):not\(\[data-main-focused="true"\]\)\s*>\s*:is\(\.main-view,\s*\.room-view-separator\)/,
    "phone layout should hide the main view when a secondary view (such as Collaborators) is focused",
  )
  assert.match(
    phoneBlock,
    /\.room-views-layout\.has-secondary:not\(\.secondary-fullscreen\)\[data-main-focused="true"\]\s*>\s*:is\(\.room-secondary-views,\s*\.room-view-separator\)/,
    "phone layout should hide secondary views when the main view is focused",
  )
  assert.match(
    phoneBlock,
    /\.room-views-layout\.has-secondary:not\(\.secondary-fullscreen\):not\(\[data-main-focused="true"\]\)\s+\.room-view-surface\.secondary-view:not\(\.view-focused\)/,
    "phone layout should show only the focused secondary view when multiple secondary views are open",
  )
  assert.match(
    phoneBlock,
    /\.room-views-layout\.has-secondary:not\(\.secondary-fullscreen\):not\(\[data-main-focused="true"\]\)\s+\.room-secondary-column\s*\{\s*display:\s*contents;\s*\}/,
    "phone layout should flatten multi-column secondary wrappers so unfocused columns never reserve empty space at 520px-700px widths",
  )
  assert.doesNotMatch(roomViewStyles, /:has\(/, "must not introduce :has() selectors")
})
