// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { insertDictatedWords } from "./dictation-insertion.js"

test("insertDictatedWords snaps a collapsed mid-word caret to the word boundary with a space", () => {
  // Caret inside a word ("ten|er") must snap to the end of the word instead of splitting it into "ten ... er".
  const endOfSingle = insertDictatedWords("tener", { start: 3, end: 3 }, "tiempo")
  assert.equal(endOfSingle.text, "tener tiempo")
  assert.equal(endOfSingle.cursor, "tener tiempo".length)

  // Caret inside a word before another word ("ten|er mañana") inserts cleanly with single spaces.
  const midSentence = insertDictatedWords("tener mañana", { start: 3, end: 3 }, "tiempo")
  assert.equal(midSentence.text, "tener tiempo mañana")
  assert.equal(midSentence.cursor, "tener tiempo".length)

  // Caret inside a word with Unicode/accented characters ("mañ|ana!") keeps trailing punctuation attached.
  const accented = insertDictatedWords("mañana!", { start: 3, end: 3 }, "pronto")
  assert.equal(accented.text, "mañana pronto!")
  assert.equal(accented.cursor, "mañana pronto".length)

  // Caret already at a word boundary before punctuation ("Hello|!") does not jump past punctuation.
  const beforePunct = insertDictatedWords("Hello!", { start: 5, end: 5 }, "world")
  assert.equal(beforePunct.text, "Hello world!")

  // Non-collapsed selection still replaces the selected characters explicitly.
  const replaced = insertDictatedWords("tener", { start: 2, end: 5 }, "go")
  assert.equal(replaced.text, "te go")
})
