// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { appViewStyles } from "./app-view-styles.js"

test("row 2718: App View styles Folder Grants inputs with theme tokens and raises phone controls to 44px without :has()", () => {
  assert.match(appViewStyles, /\.terminal-os\s+\.app-dev-mode-input\s*\{[^}]*background:\s*var\(--paper\)[^}]*color:\s*var\(--ink\)/, "styles .app-dev-mode-input with theme tokens")
  const mediaMatches = [...appViewStyles.matchAll(/@media \(max-width: 700px\) \{([\s\S]*?)\n\}/g)]
  const lastPhone = mediaMatches.at(-1)?.[1]
  assert.ok(lastPhone, "appViewStyles defines a trailing @media (max-width: 700px) block")
  assert.match(lastPhone, /\.app-view-agent-actions\s+\.window-action/, "covers docked App agent pane header actions")
  assert.match(lastPhone, /\.app-connect-form\s+:is\(\.ui-input\.ui-input\.ui-input,\s*\.ui-select\.ui-select\)/, "covers App Connect select and password inputs")
  assert.match(lastPhone, /\.app-dev-mode-input/, "covers Folder Grants path inputs")
  assert.match(lastPhone, /\.app-folder-grant-row/, "wraps Folder Grants rows on phone")
  assert.doesNotMatch(lastPhone, /:has\(/, "trailing phone block uses no :has()")
})
