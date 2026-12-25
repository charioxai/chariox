// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { buttonStyles } from "./button-styles.js"

test("row 2172: a narrow History card beside an agent wraps its header instead of drawing time over name or clipping off the right", () => {
  const card = buttonStyles.match(/^\.terminal-os \.room-history-card \{([^}]*)\}/m)?.[1] ?? ""
  const header = buttonStyles.match(/^\.terminal-os \.room-history-card > header \{([^}]*)\}/m)?.[1] ?? ""
  const time = buttonStyles.match(/^\.terminal-os \.room-history-card time \{([^}]*)\}/m)?.[1] ?? ""
  assert.ok(card && header && time, "expected all three room-history-card layout rules")
  assert.match(card, /\bmin-width:\s*0\b/, "card grid item shrinks within its narrow column")
  assert.match(header, /\bflex-wrap:\s*wrap\b/, "header wraps time below name in a narrow split pane instead of overlapping")
  assert.match(time, /\bflex:\s*0 1 auto\b/, "time shrinks/wraps inside a narrow card instead of pushing the card past the right edge")
  assert.doesNotMatch(time, /\bflex:\s*none\b/, "time layout rule must not lock flex: none")
})
