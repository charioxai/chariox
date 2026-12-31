// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { noteMime, noteOnlyPrompt, type KernelId, type PendingUserPrompt } from "@chariox/terminal-domain"
import { PendingPrompts } from "./pending-prompts.js"

test("Row 3033: pending sent note matches settled transcript chip with no placeholder text jump", async () => {
  const row: PendingUserPrompt = {
    id: "p-note-1",
    agent: { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" },
    text: noteOnlyPrompt,
    attachments: [{
      url: "note://1",
      mime: noteMime,
      filename: "Note: Use this wording",
    }],
    state: "sending",
    sentAtMs: Date.now(),
  }
  const container = document.createElement("div")
  document.body.appendChild(container)
  const root = createRoot(container)
  try {
    await act(async () => { root.render(<PendingPrompts rows={[row]} />) })
    const prompt = container.querySelector(".freeform-user-prompt")
    assert.ok(prompt, "pending turn renders user prompt bubble")
    assert.doesNotMatch(prompt.textContent ?? "", /Please read the attached notes/, "must not flash hidden noteOnlyPrompt text before hand-off")
    assert.equal(container.querySelectorAll("small").length, 0, "must not render raw <small> filename that jumps to a chip")
    const chip = prompt.querySelector('.freeform-attachment-strip[data-context="sent"] .freeform-attachment-chip[data-kind="note"]')
    assert.ok(chip, "pending note renders the same sent note chip as settled UserPrompt")
    assert.equal(chip.querySelector(".freeform-attachment-file")?.textContent, "Note")
    const caption = chip.querySelector(".freeform-attachment-meta")?.textContent?.trim() ?? ""
    assert.equal(caption, "Use this wording", "pending note shows the caption without repeating Note:")
  } finally {
    await act(async () => { root.unmount() })
    container.remove()
  }
})
