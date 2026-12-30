// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { carryStyles } from "./carry-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"

test("carryStyles raises carried panel header actions to --touch-target at phone widths without covering carry-token", () => {
  const mediaIdx = carryStyles.indexOf("@media (max-width: 700px)")
  assert.notEqual(mediaIdx, -1)
  const phoneBlock = carryStyles.slice(mediaIdx)
  assert.match(phoneBlock, /\.carry-panel\s+\.carry-panel-head\s+button/, "carried panel header buttons have phone touch target rule")
  assert.doesNotMatch(phoneBlock, /\.carry-token-close/, "hover-only carry-token-close must not expand over the 40px carry-token on phone")
  assert.match(phoneBlock, /min-width:\s*var\(--touch-target\)/)
  assert.match(phoneBlock, /min-height:\s*var\(--touch-target\)/)
})

test("phoneServiceStyles clears phone dock+prompt for owner-view-indicator and raises Software Update touch targets", () => {
  assert.match(
    phoneServiceStyles,
    /\.terminal-os \.shell \.owner-view-indicator\s*\{[^}]*top:\s*auto;[^}]*bottom:\s*calc\(var\(--phone-dock-height/,
    "owner-view-indicator sits above the phone dock and prompt bar instead of covering top icons or prompt",
  )
  assert.match(
    phoneServiceStyles,
    /\.terminal-os \.shell\[data-phone-window="true"\] > \.owner-view-indicator\s*\{/,
    "owner-view-indicator under [data-phone-window=true] uses a direct-child combinator (Wave 59)",
  )
  assert.match(
    phoneServiceStyles,
    /\.terminal-os \.shell \.owner-view-indicator :is\(button,\s*\.button-compact\.button-compact\)\s*\{[^}]*min-height:\s*var\(--touch-target\)/,
    "owner-view-indicator End view button beats .button-compact.button-compact to meet --touch-target",
  )
  assert.match(
    phoneServiceStyles,
    /\.terminal-os \.shell \.settings-shell \.software-update-actions > \.window-action\s*\{[^}]*min-width:\s*var\(--touch-target\)/,
    "Software Update row action menu buttons meet --touch-target width on phone",
  )
  assert.match(
    phoneServiceStyles,
    /\.terminal-os \.shell \.settings-shell \.software-update-link\s*\{[^}]*min-height:\s*var\(--touch-target\)/,
    "Software Update What's new link meets --touch-target height on phone",
  )
})
