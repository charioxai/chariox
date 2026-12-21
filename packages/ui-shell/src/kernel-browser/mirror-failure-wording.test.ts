// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserFailureReason } from "./diagnostics.js"
import { browserViewInterrupted } from "./failure-wording.js"

// The mirror v2 validator throws "mirror lost base" without the "MP-11: " tracker prefix; older builds sent it with
// the prefix. Either way a lost mirror base reads as the page changing under the view, not as an unexpected problem.
const changed = "The browser view stopped because the page changed under the view. Reconnecting…"

for (const message of ["mirror lost base", "foreign mirror packet", "stale or foreign mirror"]) {
  test(`a mirror's "${message}" reads as the page changing under the view, with or without the tracker prefix`, () => {
    assert.equal(browserViewInterrupted(browserFailureReason(new Error(message))), changed)
    assert.equal(browserViewInterrupted(browserFailureReason(new Error(`MP-11: ${message}`))), changed)
    assert.equal(browserViewInterrupted(message), changed)
    assert.equal(browserViewInterrupted(`MP-11: ${message}`), changed)
  })
}

test("only the fixed mirror wording passes through; other text stays redacted", () => {
  assert.equal(browserFailureReason(new Error("mirror lost base at https://example.test/private")), "unclassified_error")
  assert.equal(browserViewInterrupted("mirror lost base at https://example.test/private"), "The browser view stopped because of an unexpected problem. Reconnecting…")
})
