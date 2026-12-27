// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { incomingCallStyles } from "./incoming-call-surface.js"

test("row 2724: phone incoming/active call composer and banner controls meet 44px touch targets without :has()", () => {
  const mediaMatches = [...incomingCallStyles.matchAll(/@media \(max-width: 700px\) \{([\s\S]*?)\n\}/g)]
  const phone = mediaMatches.at(-1)?.[1]
  assert.ok(phone, "incomingCallStyles defines a trailing @media (max-width: 700px) block")
  assert.match(phone, /\.call-phone-prompt\s+\.call-prompt-input/, "covers phone call prompt input")
  assert.match(phone, /\.call-phone-prompt\s+:is\(\.prompt-icon-button,\s*\.send-button\)/, "covers phone call prompt mic/send buttons")
  assert.match(phone, /\.call-banner-guidance\s+input/, "covers call banner guidance input")
  assert.match(phone, /\.call-banner-guidance\s+:is\(\.prompt-icon-button,\s*\.send-button\)/, "covers call banner mic/send buttons")
  assert.match(phone, /\.incoming-call-banners\s+:is\(\.center-card-actions,\s*\[data-call-actions\]\)/, "covers call banner action buttons")
  assert.doesNotMatch(phone, /:has\(/, "incomingCallStyles phone block uses no :has()")
})
