// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { agentsPanelStyles } from "./agents-panel/agents-panel-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

test("row 1600: phone agents drawer and overview sheet contain-intrinsic-size match rendered height and agents-panel-styles uses registry tokens", () => {
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item\s*\{[^}]*contain-intrinsic-size:\s*auto\s+calc\(var\(--px\)\s*\*\s*66\)/,
    "phone Start drawer agent row intrinsic height should match the 3-line 66px rendered row",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\.overview-sheet\[data-phone-sheet\]\s+\.overview-grid\s*>\s*\.window-card\s*\{[^}]*contain-intrinsic-size:\s*auto\s+calc\(var\(--px\)\s*\*\s*259\)/,
    "phone overview card content-box intrinsic height should account for card padding/border to avoid scroll-reveal jump",
  )
  for (const privateVar of [
    "var(--panel-section-gap)",
    "var(--panel-header-gap)",
    "var(--panel-header-height)",
    "var(--panel-column-gap)",
    "var(--panel-row-gap)",
    "var(--panel-line-height)",
  ]) {
    assert.equal(
      agentsPanelStyles.includes(privateVar),
      false,
      `agents-panel-styles.ts should use registry tokens directly instead of ${privateVar}`,
    )
  }
})
