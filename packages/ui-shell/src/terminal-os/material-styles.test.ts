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

test("tiled window backdrop reuses pre-blurred --wall-frosted with fixed attachment and filter: none once [data-frosted] is ready", () => {
  const match = materialStyles.match(/:root \.terminal-os\[data-look\]\[data-frosted\] \.shell\.variant-a \.desktop-home\[inert\] \+ \.window-layer::before\s*\{([^}]*)\}/)
  assert.ok(match, "materialStyles defines a frosted override for .desktop-home[inert] + .window-layer::before")
  const body = match[1]!
  assert.match(body, /background:\s*var\(--wall-frosted\),\s*var\(--desktop\)/, "frosted tiled backdrop reuses pre-blurred --wall-frosted")
  assert.match(body, /background-attachment:\s*fixed\b/, "frosted tiled backdrop preserves fixed attachment so wallpaper edges stay aligned with desktop")
  assert.match(body, /filter:\s*none\b/, "frosted tiled backdrop drops live full-window blur filter")
})
