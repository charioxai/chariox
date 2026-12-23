// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { renderFreeformTranscriptEntry } from "./freeform-transcript-renderer.js"

const framed = "Answer guests politely.\n\n<chariox-trigger-input kind=\"http\">\n{\"http\":{\"body_base64\":\"e30=\",\"content_type\":\"text/plain\"},\"input\":{\"prompt\":\"A room for \\u003ctwo\\u003e\"}}\n</chariox-trigger-input>"
const entry = { key: "1", role: "user" as const, agentId: "agent-1", turnId: "turn-1", createdAtMs: 1, text: framed }
const render = (systemPrompt: boolean) => renderFreeformTranscriptEntry(entry, { renderTranscriptHtml: text => text.replaceAll("<", "&lt;").replaceAll(">", "&gt;"), expandedEntryKeys: new Set(), ...systemPrompt ? { systemPrompt } : {} })

test("the owner reads the instruction and the request of an HTTP trigger, not the frame between them", () => {
  const html = render(true)
  assert.match(html, /HTTP trigger/)
  assert.match(html, /Answer guests politely\.\s+A room for &lt;two&gt;/)
  assert.doesNotMatch(html, /chariox-trigger-input|body_base64|e30=/)
})

test("a person who typed the same words keeps them", () => {
  assert.match(render(false), /chariox-trigger-input/)
})
