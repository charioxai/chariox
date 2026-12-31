// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phonePromptStyles } from "./phone-prompt-styles.js"

test("Row 3032: phone prompt attachment remove button is a borderless dismiss strip, not a second framed card", () => {
  const removeRule = phonePromptStyles.match(/\.terminal-os \.prompt-bar \.prompt-file-remove\s*\{([^}]*)\}/)?.[1] ?? ""
  assert.match(removeRule, /border:\s*0\b/, "removes inner desktop card border on phone")
  assert.match(removeRule, /border-left:\s*var\(--rule\)/, "separates dismiss strip cleanly from the tile preview")
  assert.match(removeRule, /border-radius:\s*0\b/, "no floating inner rounded card inside the tile")
  assert.match(removeRule, /background:\s*transparent\b/, "does not paint a second paper card beside the file")
  assert.match(removeRule, /width:\s*var\(--touch-target\)/, "preserves touch target width")
  assert.match(removeRule, /height:\s*100%/, "fills the tile height cleanly")
  const iconRule = phonePromptStyles.match(/\.terminal-os \.prompt-bar \.prompt-file-remove \.icon\s*\{([^}]*)\}/)?.[1] ?? ""
  assert.match(iconRule, /width:\s*var\(--size-14\)/, "shows a clear close icon on phone")
})
