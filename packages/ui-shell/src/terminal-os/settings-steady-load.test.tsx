// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { settingsWindowStyles } from "./settings-window-styles.js"

test("standalone settings-window and embedded program views reserve full height without stretching sibling subsections", () => {
  const baseRule = settingsWindowStyles.match(/\.terminal-os \.settings-window\s*\{([^}]*)\}/)?.[1] ?? ""
  assert.doesNotMatch(
    baseRule,
    /min-height:\s*100%/,
    "base .settings-window must not force min-height: 100% so sibling subsections (Voice + CallAgentSettings) stay adjacent without a viewport-tall blank gap",
  )
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \.settings-window:only-child\s*\{\s*min-height:\s*100%;\s*\}/,
    "standalone .settings-window:only-child must reserve min-height: 100% so DelayedLoadingMark and late rows do not resize the container",
  )
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \.settings-kernel-program > \.vault-design\s*\{[^}]*min-height:\s*100%;/,
    "embedded program views inside Settings must reserve min-height: 100%",
  )
})

test("Voice & Dictation rows keep stable label widths and matching single-line error height across desktop and phone", () => {
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \[data-dictation-settings\] \.nav-row-compact > \.settings-kernel-name\s*\{\s*flex:\s*0 1 auto;\s*\}/,
    "Voice choice row labels must not resize horizontally when Loading... or option text appears",
  )
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \[data-dictation-settings\] \.nav-row-compact > \.nav-row-count\s*\{\s*margin-left:\s*auto;\s*text-align:\s*right;\s*\}/,
    "Voice choice row values must right-align cleanly without pushing the label width",
  )
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \[data-dictation-settings\] \.settings-kernel-management-row\s*\{[^}]*min-height:\s*var\(--density-row\);[^}]*flex-wrap:\s*nowrap;/,
    "Voice error rows must match ChoiceRow height and stay single-line so lower rows do not jump vertically",
  )
  const phoneBlock = settingsWindowStyles.match(/@media \(max-width: 700px\) \{([\s\S]*?)\n\}/)?.[1] ?? ""
  assert.match(
    phoneBlock,
    /\[data-dictation-settings\] \.settings-kernel-management-row[\s\S]*min-height:\s*var\(--touch-target\);/,
    "phone Voice choice and error rows must share --touch-target min-height",
  )
})
