// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { materialStyles } from "./material-styles.js"

// Row 1448: a live blur is redrawn whenever pixels near its edge change, so a video beside these panels paid for both on every picture.
test("the pinned agents panel and the prompt box paint a still blurred wallpaper instead of a live blur", () => {
  const panels = String.raw`:is\(\.agents-panel\.pinned:not\(\[data-width="expanded"\]\),\.prompt-bar \.prompt-box\)`
  const live = materialStyles.indexOf(":is(.agents-panel,.prompt-box,.dock,.window-frame,.person-call-dock-layer)")
  const off = materialStyles.search(new RegExp(`${panels} \\{[^}]*backdrop-filter: none;`))
  assert.ok(live > 0 && off > live, "the rule that takes the live blur off follows the shared one")
  const still = new RegExp(`${panels}::before \\{([^}]*)\\}`).exec(materialStyles)?.[1] ?? ""
  assert.match(still, /background-attachment: fixed;/)
  assert.match(still, /filter: var\(--frost\);/)
  assert.doesNotMatch(still, /backdrop-filter/)
  assert.match(still, /pointer-events: none;/)
  // A blur fades out at its own edge, so the copy is larger than the panel and cut back to it.
  assert.match(still, /inset: calc\(-1 \* var\(--still-reach\)\);/)
  assert.match(still, /clip-path: inset\(/)
  // A panel that lies over the windows must keep blurring what is really behind it.
  assert.match(materialStyles, /\.agents-panel:not\(\.pinned\) \{ backdrop-filter: var\(--frost\); \}/)
  assert.doesNotMatch(materialStyles, /\.agents-panel\.pinned(?!:not\(\[data-width="expanded"\]\))/)
})
