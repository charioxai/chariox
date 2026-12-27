// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { storeStyles } from "./store-styles.js"

test("Store search field styles focus on its outer wrapper and hides native search cancel button", () => {
  assert.match(
    storeStyles,
    /\.terminal-os\s+\.store-search:focus-within\s*\{[^}]*outline:/,
    "outer .store-search wrapper should carry the focus ring when its input is focused",
  )
  assert.match(
    storeStyles,
    /\.terminal-os\s+\.store-search\s+input:focus-visible\s*\{[^}]*outline:\s*(?:none|0)/,
    "inner search input must override .terminal-os :focus-visible so no inner focus box collides with the wrapper",
  )
  assert.match(
    storeStyles,
    /\.terminal-os\s+\.store-search\s+input::-webkit-search-cancel-button\s*\{[^}]*(?:appearance:\s*none|display:\s*none)/,
    "native browser search cancel button must be hidden to match other Chariox search fields",
  )
  assert.match(
    storeStyles,
    /\.terminal-os\s+\.store-search-clear\s*\{[^}]*color:\s*var\(--muted\)/,
    "custom clear button uses theme muted token",
  )
  assert.match(
    storeStyles,
    /\.terminal-os\s+\.store-window\[data-compact="true"\]\s+\.store-search-clear\s*\{[^}]*width:\s*var\(--touch-target\)/,
    "compact phone clear button keeps touch-target size",
  )
})
