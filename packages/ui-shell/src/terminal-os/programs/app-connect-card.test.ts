// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { appViewStyles } from "./app-view-styles.js"

test("row 2422: App connect and recovery notices wrap their buttons under the text in narrow windows", () => {
  assert.match(
    appViewStyles,
    /\.terminal-os\s+\.app-view-recovery\s*\{[^}]*display:\s*flex;[^}]*flex-wrap:\s*wrap;/,
    ".app-view-recovery must allow wrapping when the App window is narrow",
  )
  assert.match(
    appViewStyles,
    /\.terminal-os\s+\.app-view-recovery-text\s*\{[^}]*flex:\s*1\s+1\s+200px;[^}]*min-width:\s*0;/,
    ".app-view-recovery-text must keep a wrapping basis so narrow windows stack actions beneath the text instead of crushing it beside the buttons",
  )
  assert.match(
    appViewStyles,
    /\.terminal-os\s+\.app-view-recovery-actions\s*\{[^}]*flex-wrap:\s*wrap;/,
    ".app-view-recovery-actions must also wrap cleanly on very narrow viewports",
  )
  assert.match(
    appViewStyles,
    /\.terminal-os\s+\.app-connect-form\s*\{[^}]*flex:\s*1\s+0\s+100%;/,
    ".app-connect-form must keep full-width layout below the notice text",
  )
})
