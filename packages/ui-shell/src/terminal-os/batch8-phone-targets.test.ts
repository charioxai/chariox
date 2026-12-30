// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 8 (#52-#58): phone 44px touch targets and bounds for Tab Arrangement, Calendar Popover, Pane Find, Confirm Dialogs, Undo Toast, Screenshot Editor, and Workflow Trigger Cards.
import test from "node:test"
import assert from "node:assert/strict"
import { tabArrangementStyles } from "./tab-arrangement-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { overviewStyles } from "./overview-styles.js"
import { screenshotEditorStyles } from "../styles/screenshot-editor.js"
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const here = dirname(fileURLToPath(import.meta.url))

test("phone Tab Arrangement and Calendar Popover controls meet 44px touch targets", () => {
  assert.match(
    tabArrangementStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.tab-arrangement-popover\s+:is\(\.arrangement-preset,\s*button\)\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneShellStyles,
    /\.session-flyout-panel\[aria-label="Calendar"\]\s+:is\(\.bar-button,\s*\.nav-row\)\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneShellStyles,
    /\.session-flyout-panel\[aria-label="Calendar"\]\s+\.bar-button\s*\{[^}]*min-width:\s*var\(--touch-target\);/,
  )
})

test("phone Shortcut Help search input and key-binding buttons meet 44px touch targets", () => {
  assert.match(
    overviewStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.shortcut-sheet\s+\.command-search\s+input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    overviewStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.shortcut-sheet\s+\.key-binding\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
})

test("phone Pane Find input, Confirm Dialog checkbox row, and Floating Undo Toast button meet 44px touch targets", () => {
  assert.match(
    phoneShellStyles,
    /\.agent-head\s+\.command-search\.pane-find\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneShellStyles,
    /\.pane-find\s+input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneWorkSheetStyles,
    /\[data-phone-sheet\]\s+\.machines-launch-check\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneShellStyles,
    /\.ds-toast\[data-undo-delete\]\s+\.window-tab-action\s*\{[^}]*min-height:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
  )
})

test("Screenshot Editor inherits terminal-os look, uses border-box sizing and 44px phone controls, and Workflow Trigger buttons reach 44px on phone", () => {
  const dialogSource = readFileSync(join(here, "../screenshot/editor/dialog.tsx"), "utf8")
  assert.match(dialogSource, /document\.querySelector\("\.terminal-os"\)\s*\?\?\s*document\.body/)
  assert.match(
    screenshotEditorStyles,
    /\.ds-modal\.screenshot-editor\[data-size="lg"\]\s*\{[^}]*box-sizing:\s*border-box;/,
  )
  assert.match(
    screenshotEditorStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.screenshot-editor\s+:is\(\.screenshot-editor-tools\s+\.ds-button,\s*\.screenshot-editor-swatches\s+\.ds-button,\s*\.ds-modal-footer\s+\.ds-button\)\s*\{[^}]*min-height:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
  )
  assert.match(
    screenshotEditorStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.screenshot-editor\s+\.ds-modal-footer\s*\{[^}]*flex-wrap:\s*wrap;/,
  )
  assert.match(
    phoneServiceStyles,
    /\.workflow-workbench\s+\.workflow-trigger-row\s+button\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
})

test("phone Sub-Agents stripe and tree card controls meet 44px touch targets", () => {
  assert.match(
    phoneShellStyles,
    /\[data-sub-agents-stripe\]\s+:is\(\.work-copy,\s*\.work-icon-action\)\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneShellStyles,
    /\[data-sub-agents-stripe\]\s+\.work-icon-action\s*\{[^}]*min-width:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneWorkSheetStyles,
    /\[data-sub-agents-card\]\s+:is\(\.project-tree-open,\s*\.prompt-setting\)\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    phoneWorkSheetStyles,
    /\[data-sub-agents-card\]\s+\.project-disclosure\s*\{[^}]*min-width:\s*var\(--touch-target\);/,
  )
})
