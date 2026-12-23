// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"
import { Sha256 } from "./sha256.js"

test("a streaming sha256 gives the platform's digest for every length around the block size, in any piece size", () => {
  for (const length of [0, 1, 3, 55, 56, 57, 63, 64, 65, 119, 120, 121, 128, 1000, 65_537]) {
    const data = Uint8Array.from({ length }, (_, index) => (index * 31 + (index >> 8)) & 255)
    for (const piece of [1, 7, 64, 100, 4096]) {
      const hasher = new Sha256()
      for (let at = 0; at < length; at += piece) hasher.update(data.subarray(at, Math.min(length, at + piece)))
      assert.equal(hasher.hex(), createHash("sha256").update(data).digest("hex"), `length ${length}, pieces of ${piece}`)
    }
  }
})
