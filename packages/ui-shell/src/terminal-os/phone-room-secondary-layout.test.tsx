// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { roomViewStyles } from "./room-view-styles.js"

test("phone Room layout shows only the focused pane when any secondary view is open", () => {
  const mediaStart = roomViewStyles.indexOf("@media (max-width: 700px)")
  assert.notEqual(mediaStart, -1, "expected @media (max-width: 700px) block in roomViewStyles")
  const phoneBlock = roomViewStyles.slice(mediaStart)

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
  assert.doesNotMatch(roomViewStyles, /:has\(/, "must not introduce :has() selectors")
})
