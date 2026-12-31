// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { noteMime } from "@chariox/terminal-domain"
import { renderFreeformTranscriptEntry } from "./freeform-transcript-renderer.js"
import { freeformStylesPart003 } from "../styles/freeform/part-003.js"

test("Row 3033: sent note chip renders Note once without repeating Note: and never clips its badge", () => {
  const html = renderFreeformTranscriptEntry({
    key: "u-note-1",
    agentId: "a1",
    role: "user",
    text: "",
    sourceText: "",
    attachments: [{
      id: "note-1",
      filename: "Note: Use this wording",
      mime: noteMime,
      size: 120,
      kind: "note",
      previewUrl: null,
    }],
  }, { renderTranscriptHtml: text => (text ? `<p>${text}</p>` : "") })

  const dom = new JSDOM(html)
  try {
    const chip = dom.window.document.querySelector('.freeform-attachment-chip[data-kind="note"]')
    assert.ok(chip, "sent note renders a note attachment chip")
    const text = (chip.textContent ?? "").replace(/\s+/g, " ").trim()
    assert.equal((text.match(/\bnote\b/gi) ?? []).length, 1, `expected Note once, got: ${JSON.stringify(text)}`)
    assert.match(text, /Use this wording/, "keeps the note caption")
  } finally {
    dom.window.close()
  }

  const bareHtml = renderFreeformTranscriptEntry({
    key: "u-note-2",
    agentId: "a1",
    role: "user",
    text: "",
    sourceText: "",
    attachments: [{
      id: "note-2",
      filename: "Note",
      mime: noteMime,
      size: 40,
      kind: "note",
      previewUrl: null,
    }],
  }, { renderTranscriptHtml: text => (text ? `<p>${text}</p>` : "") })
  const bareDom = new JSDOM(bareHtml)
  try {
    const bareText = (bareDom.window.document.querySelector('.freeform-attachment-chip[data-kind="note"]')?.textContent ?? "").replace(/\s+/g, " ").trim()
    assert.equal((bareText.match(/\bnote\b/gi) ?? []).length, 1, `bare Note should not repeat, got: ${JSON.stringify(bareText)}`)
  } finally {
    bareDom.window.close()
  }

  assert.match(freeformStylesPart003, /\.freeform-attachment-chip\s*\{[^}]*grid-template-columns:\s*auto\s+minmax\(0,\s*1fr\)\s+auto/, "badge column sizes to its label instead of clipping at var(--top-h)")
  assert.match(freeformStylesPart003, /\.freeform-attachment-thumb\s*\{[^}]*min-width:\s*var\(--top-h\);[^}]*width:\s*auto/, "thumb expands to fit Note without horizontal clipping")
  assert.match(freeformStylesPart003, /\.freeform-attachment-strip\[data-context="sent"\]\s+\.freeform-attachment-chip\[data-kind="note"\]\s*\{[^}]*max-width:\s*100%/, "sent note chip uses full bubble width")
})
