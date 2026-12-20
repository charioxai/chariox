// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { resolveAutocorrect, suggestWords } from "./autocorrect.js"
import { getLangModel } from "./lm-en-es.js"

test("typing reuses the dictionary's accent folds even on a prefix miss", t => {
  getLangModel("en")
  getLangModel("es")
  const replace = t.mock.method(String.prototype, "replace")
  const english = suggestWords("thid", "en")
  const spanish = suggestWords("buenso", "es")
  const operations = replace.mock.callCount()
  replace.mock.restore()

  // Only the two typed prefixes and their correction attempts need normalization.
  assert.ok(operations <= 24, `Repeated string replacements while typing: ${operations}`)
  assert.ok(english.includes("this"))
  assert.ok(spanish.includes("buenos"))
})

test("keyboard completions preserve frequency, accent variants and correction priority", () => {
  assert.deepEqual(suggestWords("ta", "es"), ["también", "tanto", "tardes"])
  assert.equal(suggestWords("Teh", "en")[0], "The")
  assert.equal(resolveAutocorrect("handlenthat", "en"), "handle that")
  assert.equal(resolveAutocorrect("manana", "es"), "mañana")
})
