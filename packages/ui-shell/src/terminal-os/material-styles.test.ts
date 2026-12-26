// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { materialStyles } from "./material-styles.js"

test("tiled desktop window backdrop reuses the pre-frosted wallpaper when data-frosted is ready", () => {
  assert.match(
    materialStyles,
    /\.terminal-os\[data-look\] \.shell\.variant-a \.desktop-home\[inert\] \+ \.window-layer::before\s*\{[^}]*background:\s*var\(--wall\),\s*var\(--desktop\);[^}]*background-attachment:\s*fixed;[^}]*filter:\s*var\(--frost\);/,
    "without data-frosted, tiled windows keep the live blur fallback",
  )
  assert.match(
    materialStyles,
    /:root \.terminal-os\[data-look\]\[data-frosted\] \.shell\.variant-a \.desktop-home\[inert\] \+ \.window-layer::before\s*\{[^}]*background:\s*var\(--wall-frosted\),\s*var\(--desktop\);[^}]*background-attachment:\s*fixed;[^}]*filter:\s*none;/,
    "when data-frosted is set, tiled windows must reuse --wall-frosted with filter: none instead of live blurring the full viewport",
  )
})
