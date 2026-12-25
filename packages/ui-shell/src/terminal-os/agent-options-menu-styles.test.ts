// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { prototypeStyles } from "./prototype-styles.js"

test("Row 1659: mid-turn 'applies after this turn' note sits on row 2 without squeezing the value or wrapping the chevron", () => {
  assert.match(
    prototypeStyles,
    /\.agent-option-row:has\(>\s*\.agent-option-after-turn\)\s*>\s*\.icon\s*\{[^}]*grid-column:\s*3[^}]*grid-row:\s*1/,
    "trailing chevron must stay pinned to column 3, row 1 when the after-turn note is shown",
  )
  assert.match(
    prototypeStyles,
    /\.agent-option-row\s*>\s*\.agent-option-after-turn\s*\{[^}]*grid-column:\s*1\s*\/\s*3[^}]*grid-row:\s*2/,
    "applies-after-this-turn note must sit on row 2 instead of taking a 4th implicit grid cell",
  )
})

test("Row 2485: long agent menu values truncate with trailing ellipsis inside column 2 instead of clipping from the left into the label", () => {
  const strongRule = prototypeStyles.match(/^\.terminal-os \.agent-option-row strong \{([^}]*)\}/m)?.[1] ?? ""
  const valueRule = prototypeStyles.match(/^\.terminal-os \.agent-option-row strong > \.agent-option-value \{([^}]*)\}/m)?.[1] ?? ""
  assert.ok(strongRule, "expected .agent-option-row strong rule")
  assert.ok(valueRule, "expected .agent-option-row strong > .agent-option-value truncation rule")
  assert.match(strongRule, /\bjustify-content:\s*safe flex-end\b/, "flex container must use safe flex-end so overflowing text never clips from the left")
  assert.match(valueRule, /\bmin-width:\s*0\b/, "value span must shrink inside the flex value cell")
  assert.match(valueRule, /\btext-overflow:\s*ellipsis\b/, "value span must truncate long values with a trailing ellipsis")
})
