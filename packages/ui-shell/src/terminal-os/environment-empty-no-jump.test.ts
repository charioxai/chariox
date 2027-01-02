// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { environmentStyles } from "./environment-styles.js"

test("Environment empty state keeps stable line and action width when toggling Draft with agent / Stop", () => {
  assert.match(
    environmentStyles,
    /\.terminal-os \.env-empty-line\s*\{[^}]*width:\s*100%;[^}]*text-align:\s*center;/,
    "Empty Environment status line must span full width so switching to 'Drafting with agent' does not resize it",
  )
  assert.match(
    environmentStyles,
    /\.terminal-os \.env-empty \.button-secondary\s*\{[^}]*min-width:\s*18ch;[^}]*justify-content:\s*center;/,
    "Draft with agent / Stop button must reserve width so toggling does not jump or resize it",
  )
})
