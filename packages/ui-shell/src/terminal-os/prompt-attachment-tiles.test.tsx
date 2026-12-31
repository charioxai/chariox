// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { noteFile, noteMime } from "@chariox/terminal-domain"
import { PromptAttachmentTilesView } from "./prompt-attachment-tiles-view.js"

test("Row 2925: note chip shows the NOTE kind once and leads with the note's own words", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const file = noteFile({
    quote: "Feijóo pone fecha a su investidura mientras Abascal deja en el aire",
    comment: "Check the date and quote in this headline",
    source: { kind: "kernel_browser", url: "https://elpais.com/" },
  })
  await act(async () => {
    root.render(
      <PromptAttachmentTilesView
        attachments={[{ url: "blob:note-1", mime: noteMime, filename: file.name }]}
        onRemove={() => {}}
        onEdit={() => {}}
      />,
    )
  })

  const tile = host.querySelector<HTMLElement>('[data-attachment-tile][data-kind="note"]')!
  assert.ok(tile, "note attachment tile must render")
  const glyph = tile.querySelector<HTMLElement>(".prompt-file-glyph")!.textContent?.trim()
  const label = tile.querySelector<HTMLElement>(".prompt-file-name")!.textContent?.trim() ?? ""
  assert.equal(glyph, "NOTE", "tile glyph shows the NOTE kind once")
  assert.equal(label.startsWith("Check the date"), true, `note label must lead with the note's own words, got ${JSON.stringify(label)}`)
  assert.equal(/^note:/i.test(label), false, `note label must not repeat 'Note:' prefix, got ${JSON.stringify(label)}`)
  assert.equal(label.includes("…") && label.endsWith("line"), false, `note label must not middle-truncate prose like a file extension, got ${JSON.stringify(label)}`)
  assert.equal(tile.getAttribute("title"), "Check the date and quote in this headline")
  const editButton = tile.querySelector<HTMLButtonElement>("button.prompt-file-edit")!
  assert.ok(editButton.contains(tile.querySelector(".prompt-file-name")!), "clicking a note's words on the wider tile must trigger edit")
})
