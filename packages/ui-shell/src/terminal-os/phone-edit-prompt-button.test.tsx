// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { renderToStaticMarkup } from "react-dom/server"
import { paneStyles } from "./pane-styles.js"
import { PaneTurnInfo } from "./pane-turn-info.js"

test("row 1763: edit-prompt button cannot steal clicks while hidden and is visible at 44px touch target on phones", () => {
  const turn = {
    turn_id: "turn-1",
    prompt_id: "prompt-1",
    lifecycle: "completed",
    started_at_ms: 1_700_000_000_000,
    completed_at_ms: 1_700_000_003_000,
  } as unknown as SessionHistoryOutlineTurn
  const html = renderToStaticMarkup(<PaneTurnInfo turn={turn} onEdit={() => {}} />)
  assert.match(html, /class="ap-edit"/)
  assert.match(html, /data-action="edit-prompt"/)
  assert.match(html, /aria-label="Edit and resend"/)

  // Desktop hidden state must disable pointer events so an invisible button never catches clicks or taps.
  assert.match(paneStyles, /\.ap-info \.ap-edit \{[^}]*opacity:\s*0;[^}]*pointer-events:\s*none;[^}]*\}/)
  assert.match(paneStyles, /\.ap-turn:hover \.ap-info \.ap-edit,\s*\.ap-turn:focus-within \.ap-info \.ap-edit \{[^}]*opacity:\s*1;[^}]*pointer-events:\s*auto;[^}]*\}/)

  // Phone / touch viewports follow DESIGN_SPEC: visible (opacity: 1) and 44px (--touch-target).
  const phoneRule = paneStyles.match(/@media \(max-width:\s*700px\),\s*\(hover:\s*none\)\s*\{[^}]*\.ap-info \.ap-edit\s*\{[^}]*\}[^}]*\}/)
  assert.ok(phoneRule, "paneStyles must include a phone/non-hover media rule for .ap-info .ap-edit")
  assert.match(phoneRule[0], /opacity:\s*1;/)
  assert.match(phoneRule[0], /pointer-events:\s*auto;/)
  assert.match(phoneRule[0], /width:\s*var\(--touch-target\);/)
  assert.match(phoneRule[0], /height:\s*var\(--touch-target\);/)
})
