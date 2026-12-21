// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { formatElapsed } from "./elapsed.js"

const minute = 60_000

test("relative Room time uses the requested compact units", () => {
  const now = Date.UTC(2026, 8, 5, 20, 0)
  assert.equal(formatElapsed(now - 20_000, now), "0m")
  assert.equal(formatElapsed(now - 27 * minute, now), "27m")
  assert.equal(formatElapsed(now - 2 * 60 * minute, now), "2h")
  assert.equal(formatElapsed(now - (24 * 60 + 4 * 60 + 27) * minute, now), "1d 4h")
  assert.equal(formatElapsed(now - (8 * 24 * 60 + 4 * 60) * minute, now), "1w 1d")
  assert.equal(formatElapsed(now - 38 * 24 * 60 * minute, now), "1M 1w")
  assert.equal(formatElapsed(now - 400 * 24 * 60 * minute, now), "1y 1M")
  assert.equal(formatElapsed(now + 5 * minute, now), "0m")
})
