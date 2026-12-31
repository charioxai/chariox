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
import { subAgentStyles } from "./sub-agent-styles.js"
import { screenshotEditorStyles } from "../styles/screenshot-editor.js"
import { readFileSync } from "node:fs"

const screenshotEditorDialogSource = new URL("../../src/screenshot/editor/dialog.tsx", import.meta.url)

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

test("phone Pane Find input, header limit, Confirm Dialog checkbox row, and Floating Undo Toast button meet 44px touch targets", () => {
  assert.match(
    phoneShellStyles,
    /\.shell\s+\.agent-head\.finding\s*\{[^}]*height:\s*auto;\s*max-height:\s*none;/,
  )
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
  const dialogSource = readFileSync(screenshotEditorDialogSource, "utf8")
  assert.match(dialogSource, /document\.querySelector\("\[data-terminal-os\]"\)\s*\?\?\s*document\.querySelector\("\.terminal-os"\)\s*\?\?\s*document\.body/)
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
    /\[data-sub-agents-card\]\s+\.project-tree-open\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.doesNotMatch(
    phoneWorkSheetStyles,
    /\[data-sub-agents-card\][^\n]*\.prompt-setting/,
  )
  assert.match(
    subAgentStyles,
    /\[data-sub-agents-card\]\s+\.sub-agent-entry:hover,\s*\.terminal-os\s+\[data-sub-agents-card\]\s+\.sub-agent-entry:focus-within\s*\{\s*background:\s*var\(--surface-hover\);/,
  )
  assert.match(
    screenshotEditorStyles,
    /\.screenshot-editor-stage\s*\{[^}]*padding:\s*calc\(var\(--px\) \* 4\);\s*box-sizing:\s*border-box;/,
  )
  assert.match(
    phoneWorkSheetStyles,
    /\[data-sub-agents-card\]\s+\.project-disclosure\s*\{[^}]*min-width:\s*var\(--touch-target\);/,
  )
})

test("Sub-Agents fade is a panel overlay without a CSS mask, ShortcutHelp clears phone Dictate pill, and ScreenshotEditor matches sheet colour without trailing dividers", () => {
  assert.match(subAgentStyles, /\.sub-agent-footer::after\s*\{[^}]*linear-gradient\(to right, transparent, var\(--panel\)\)/)
  assert.doesNotMatch(subAgentStyles, /mask-image:/)
  assert.match(
    subAgentStyles,
    /\.sub-agent-entry:hover \.sub-agent-footer::after,\s*\.terminal-os \[data-sub-agents-card\] \.sub-agent-entry:focus-within \.sub-agent-footer::after\s*\{\s*background:\s*linear-gradient\(to right, transparent, var\(--surface-hover\)\), linear-gradient\(to right, transparent, var\(--panel\)\);/,
    "the fade of a highlighted row ends in the highlight, not in the plain card",
  )
  assert.match(
    overviewStyles,
    /\.shortcut-sheet\[data-phone-sheet\]\s+\.shortcut-help\s*\{[^}]*padding-bottom:\s*calc\(var\(--touch-target\)/,
  )
  assert.match(
    screenshotEditorStyles,
    /\.ds-modal\.screenshot-editor\[data-size="lg"\]\s+\.ds-modal-inner\s*\{[^}]*background:\s*var\(--panel\);/,
  )
  assert.match(
    screenshotEditorStyles,
    /\.screenshot-editor-tool-group:last-child\s*\{[^}]*border-right:\s*0;/,
  )
  assert.match(
    screenshotEditorStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.ds-modal\.screenshot-editor\[data-size="lg"\]\s*>\s*\.ds-modal-inner\[data-phone-sheet\]\s*\{[^}]*padding-inline:\s*0;/,
  )
  assert.match(
    screenshotEditorStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.screenshot-editor\s+\.screenshot-editor-tool-group\s*\{[^}]*border-right:\s*0;/,
  )
  assert.match(
    screenshotEditorStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.screenshot-editor\s+\.ds-modal-footer\s*>\s*span\s*\{[^}]*flex:\s*1 0 100%;/,
  )
})
