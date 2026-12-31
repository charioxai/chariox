// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { noteFile, noteLabel, noteMime } from "./note-attachment.js"

test("Row 2925: noteFile uses the note's own words first without repeating a 'Note:' prefix", () => {
  const withComment = noteFile({
    quote: "Feijóo pone fecha a su investidura",
    comment: "Check the date in this headline",
    source: { kind: "kernel_browser", url: "https://elpais.com/" },
  })
  assert.equal(withComment.type, noteMime)
  assert.equal(withComment.name, "Check the date in this headline")
  assert.equal(withComment.name.startsWith("Note:"), false)

  const quoteOnly = noteFile({
    quote: "Feijóo pone fecha a su investidura mientras Abascal deja en el aire",
    comment: "",
    source: { kind: "kernel_browser", url: "https://elpais.com/" },
  })
  assert.equal(quoteOnly.name, noteLabel({ quote: "Feijóo pone fecha a su investidura mientras Abascal deja en el aire", comment: "" }))
  assert.equal(quoteOnly.name.startsWith("Feijóo pone fecha"), true)
  assert.equal(quoteOnly.name.startsWith("Note:"), false)
})
