// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

test("Apps Launcher phone sheet keeps a stable flex-column grid height while filtering", () => {
  assert.match(
    phoneWorkSheetStyles,
    /\.terminal-os \.shell \.shell-overlay > \.apps-launcher-sheet\[data-phone-sheet\]\s*\{[^}]*display:\s*flex;[^}]*flex-direction:\s*column;[^}]*overflow:\s*hidden;/,
    "Phone Apps Launcher sheet must use flex-column layout so its grid fills the sheet",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\.terminal-os \.apps-launcher-sheet\[data-phone-sheet\] > \.apps-launcher-grid\s*\{[^}]*flex:\s*1 1 auto;[^}]*min-height:\s*0;[^}]*align-content:\s*start;[^}]*overflow:\s*auto;/,
    "Phone Apps Launcher grid must stay full-height and scroll internally instead of resizing on search",
  )
})
