// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1810: standalone Browser on phone fills its full area without the scrolling-list bottom fade scrim covering page content.
import assert from "node:assert/strict"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("row 1810: phone window-body bottom fade scrim excludes standalone Browser windows", () => {
  assert.doesNotMatch(
    phoneShellStyles,
    /\.terminal-os\s+\.shell\s+\.window-body::after\s*\{/,
    "unscoped .window-body::after paints a 40px panel haze over the bottom of standalone Browser pages",
  )
  assert.match(
    phoneShellStyles,
    /\.terminal-os\s+\.shell\s+\.window-frame:not\(\[data-window-feature="browser"\]\)\s*>\s*\.window-body::after\s*\{/,
    "bottom fade scrim must apply only to non-browser windows",
  )
})
