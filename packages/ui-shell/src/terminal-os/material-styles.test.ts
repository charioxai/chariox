// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { materialStyles } from "./material-styles.js"

test("row 2168: collapsed 42 px Room rail uses round corners and button-curve radius instead of squircle", () => {
  // Blink's corner-shape: squircle clips diagonally across a narrow 42 px tall rail when 2 * --pane-curve exceeds its width.
  const match = materialStyles.match(/\.inner-panel-collapsed\s+(?:>\s*)?\.inner-panel\s*\{([^}]*)\}/)
  assert.ok(match, "materialStyles defines a dedicated rule for .inner-panel-collapsed .inner-panel")
  const body = match[1]!
  assert.match(body, /corner-shape:\s*round\b/, "collapsed rail overrides corner-shape to round")
  assert.match(body, /border-radius:\s*var\(--button-curve\)/, "collapsed rail uses --button-curve so 2 * radius stays inside 42 px")
})
