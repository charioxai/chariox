// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { settingsWindowStyles } from "./settings-window-styles.js"

test("Settings > Apps Browser row reserves stable state and action widths in lazy Settings stylesheet", () => {
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \[data-settings-app="browser"\] \[data-settings-app-state\]\s*\{[^}]*min-width:\s*11ch;[^}]*min-height:\s*1em;[^}]*text-align:\s*right;/,
    "Browser state slot must reserve width and height while loading so arriving 'Stopped'/'Running' does not shift the row",
  )
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \[data-settings-app="browser"\] \[data-action="restart-browser"\]\s*\{[^}]*min-width:\s*9ch;[^}]*justify-content:\s*center;/,
    "Browser action button must keep one width between 'Restart' and 'Start' so it does not resize when status arrives",
  )
})
