// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { paneStripStyles } from "./pane-strip-styles.js"

test("Row 2644: narrow Room footer hides redundant [data-room-kernel] so workspace name is not crushed", () => {
  assert.match(
    paneStripStyles,
    /@container room-footer \(max-width: 480px\) \{[^\n]*\.room-footer-field\[data-room-kernel\][^\n]*display:\s*none/,
    "narrow Room footer (<=480px) must hide redundant machine name [data-room-kernel] so workspace name fits",
  )
})

test("Row 2644: phone Room footer actions and collapsed rail controls meet 44px --touch-target", () => {
  assert.match(
    paneStripStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*?\.room-window-footer:not\(\[data-sub-agents-footer\]\)\s+:is\(\.room-footer-step,\s*\.pane-action\)\s*\{[^}]*min-width:\s*var\(--touch-target\);\s*min-height:\s*var\(--touch-target\)/,
    "phone Room footer buttons (step, overview, settings) must be >= var(--touch-target)",
  )
  assert.match(
    paneStripStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*?\.room-shell\.inner-panel-collapsed,\s*\.terminal-os \.workflow-shell\.inner-panel-collapsed\s*\{[^}]*calc\(var\(--touch-target\)/,
    "phone collapsed Room/Workflow rail must be wide enough for var(--touch-target) controls without clipping",
  )
  assert.match(
    paneStripStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*?\.inner-panel-collapsed\s+\.inner-panel-head\s*\{[^}]*min-height:\s*calc\(var\(--touch-target\)[^}]*height:\s*auto/,
    "phone collapsed rail header must grow to at least --touch-target (overriding 28px --nav-section-height) so the 44px Expand panel button is not clipped or overlapping",
  )
  assert.match(
    paneStripStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*?\.inner-panel-collapsed\s+:is\(\.inner-panel-head button,\s*\.inner-panel-tabs \.nav-row,\s*\.room-hidden > \.nav-row\)\s*\{[^}]*min-width:\s*var\(--touch-target\);\s*min-height:\s*var\(--touch-target\)/,
    "phone collapsed rail buttons (Expand panel, section tabs, Hidden) must be >= var(--touch-target)",
  )
})
