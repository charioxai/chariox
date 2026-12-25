// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { buttonStyles } from "./button-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { roomPhoneServiceLayout } from "./room-window.js"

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

test("row 2172: History uses the full-width phone service layout instead of splitting half-width beside an agent on a phone", () => {
  assert.equal(
    roomPhoneServiceLayout("history", { workbench: false, terminal: false, browser: false, files: false }),
    "menu",
    "focused History view must activate phone service menu layout so phone hides the sidebar and agents split",
  )
  assert.equal(
    roomPhoneServiceLayout("agents", { workbench: true, terminal: true, browser: true, files: true }),
    undefined,
    "Agents main view keeps normal layout",
  )
  assert.match(phoneServiceStyles, /\.terminal-os \.shell \[data-room-window\]\[data-phone-service-view="true"\]\s*\{[^}]*grid-template-columns:\s*minmax\(0,1fr\)/)
  assert.match(phoneServiceStyles, /\.terminal-os \.shell \.room-views-layout\[data-phone-service-layout\]\s*\{[^}]*grid-template:\s*minmax\(0,1fr\)\s*\/\s*minmax\(0,1fr\)/)
})
