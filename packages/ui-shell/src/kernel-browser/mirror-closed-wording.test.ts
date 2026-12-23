// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserFailureReason } from "./diagnostics.js"
import { browserViewInterrupted } from "./failure-wording.js"
import { MirrorFlowClosed } from "./mirror-transport.js"

// The mirrors now throw their fixed "closed" messages without the "MP-08: " tracker prefix; older builds sent them with
// the prefix. Either way a closed mirror or region reads as the page view being closed, not as an unexpected problem.
const closed = "The browser view stopped because the page view was closed. Reconnecting…"
const messages = [
  "mirror closed",
  "mirror closed during navigation",
  "mirror closed during validation",
  "mirror closed during transfer",
  "region surface retired",
  "region closed before its input was sent",
]

for (const message of messages) {
  test(`a mirror's "${message}" reads as the page view being closed, with or without the tracker prefix`, () => {
    assert.equal(browserViewInterrupted(browserFailureReason(new Error(message))), closed)
    assert.equal(browserViewInterrupted(browserFailureReason(new Error(`MP-08: ${message}`))), closed)
    assert.equal(browserViewInterrupted(message), closed)
    assert.equal(browserViewInterrupted(`MP-08: ${message}`), closed)
  })
}

test("a closed mirror flow reads as the page view being closed", () => {
  assert.equal(browserViewInterrupted(browserFailureReason(new MirrorFlowClosed(new Error("socket reset at https://example.test/private")))), closed)
})

test("only the fixed closed wording passes through; other text stays redacted", () => {
  for (const message of ["mirror closed at https://example.test/private", "region surface retired for https://example.test/private", "mirror closed during private-step"]) {
    assert.equal(browserFailureReason(new Error(message)), "unclassified_error")
    assert.equal(browserViewInterrupted(message), "The browser view stopped because of an unexpected problem. Reconnecting…")
  }
})
