// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { clientStorageChoiceKey } from "./client-storage.js"

test("a choice key reads only its own choices", () => {
  const key = clientStorageChoiceKey("chariox.test.choice", ["os", "classic"])
  assert.equal(key.parse("os"), "os")
  assert.equal(key.parse("classic"), "classic")
  assert.equal(key.parse("OS"), undefined)
  assert.equal(key.parse(""), undefined)
  assert.equal(key.serialize("os"), "os")
})
