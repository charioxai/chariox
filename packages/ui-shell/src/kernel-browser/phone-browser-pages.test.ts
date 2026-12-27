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

test("row 2535: folded phone Browser keeps --phone-prompt-reserve so the floating Show prompt pill never covers bottom-right buttons", () => {
  assert.doesNotMatch(phoneBrowserStyles, /data-phone-prompt-folded/, "Browser must not drop bottom prompt reserve when the prompt bar folds to the Show prompt pill")
  const match = phoneBrowserStyles.match(/\.terminal-os\s+\.workspace-browser\s*\{([^}]+)\}/)
  assert.ok(match, "expected a compact .workspace-browser padding rule")
  const rule = match[1]!
  assert.match(rule, /padding:\s*0\s+0\s+var\(--phone-prompt-reserve/, "compact .workspace-browser must always reserve --phone-prompt-reserve")
  assert.match(rule, /box-sizing:\s*border-box/, "padding reserve must stay inside the Browser surface height")
})

test("row 2535: phone browser keeps --phone-prompt-reserve bottom padding when the prompt bar is folded so Show prompt never covers page buttons", () => {
  assert.doesNotMatch(
    phoneBrowserStyles,
    /\[data-phone-prompt-folded="true"\]\s*\.workspace-browser/,
    "workspace-browser must not drop --phone-prompt-reserve when the phone prompt bar is folded",
  )
  const match = phoneBrowserStyles.match(/\.terminal-os\s+\.workspace-browser\s*\{([^}]+)\}/)
  assert.ok(match, "expected a phone .workspace-browser padding rule")
  assert.match(
    match[1]!,
    /padding:\s*0\s+0\s+var\(--phone-prompt-reserve\b/,
    "phone .workspace-browser must reserve --phone-prompt-reserve at the bottom so the folded Show prompt pill sits below page content",
  )
})
