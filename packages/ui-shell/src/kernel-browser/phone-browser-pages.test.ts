// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phoneBrowserStyles } from "./phone-browser-pages.js"

test("row 1810: phone browser address bar loading spinner fits inside the 18px icon slot without touching placeholder text", () => {
  const match = phoneBrowserStyles.match(/\.phone-browser-url-icon\s+\.kernel-browser-tab-loading-spinner\s*\{([^}]+)\}/)
  assert.ok(match, "expected a rule for the spinner in the icon slot")
  const rule = match[1]!
  assert.match(rule, /width:\s*calc\(var\(--px\)\s*\*\s*15\)/, "spinner width must match the 15px globe icon inside the 18px slot")
  assert.match(rule, /height:\s*calc\(var\(--px\)\s*\*\s*15\)/, "spinner height must match the 15px globe icon inside the 18px slot")
  assert.match(rule, /box-sizing:\s*border-box/, "spinner border must stay inside the 15px diameter")
  assert.match(rule, /position:\s*static/, "the icon slot centres the spinner in itself")
  assert.match(rule, /margin:\s*0/, "spinner must center on the 18px icon slot")
})
