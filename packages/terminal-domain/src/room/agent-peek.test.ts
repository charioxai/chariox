// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { parseAgentTranscriptEntryPageResponse, parseAgentTranscriptPeekResponse, peekAgentTranscriptRequest, readAgentTranscriptEntryRequest } from "./agent-peek.js"

test("peek requests carry only what the caller gives", () => {
  assert.deepEqual(peekAgentTranscriptRequest("room", "a"), { PeekAgentTranscript: { session_id: "room", agent_id: "a" } })
  assert.deepEqual(peekAgentTranscriptRequest("room", "a", 10, "42"), { PeekAgentTranscript: { session_id: "room", agent_id: "a", limit: 10, before: "42" } })
  assert.deepEqual(readAgentTranscriptEntryRequest("room", "a", "history:4:6", 4000), { ReadAgentTranscriptEntry: { session_id: "room", agent_id: "a", entry_id: "history:4:6", offset: 4000 } })
})

test("a peek and an entry page parse, and a malformed one is refused", () => {
  const row = { entry_id: "history:4:6", kind: "tool_call", title: "Ran cargo build", status: "running", at_ms: 1000, duration_ms: 60_000, chars: 120 }
  const peek = parseAgentTranscriptPeekResponse({ AgentTranscriptPeek: { peek: { agent_id: "a", entries: [row], before: "4" } } })
  assert.equal(peek.entries[0]!.title, "Ran cargo build")
  assert.throws(() => parseAgentTranscriptPeekResponse({ AgentTranscriptPeek: { peek: { agent_id: "a", entries: [{ ...row, status: "stuck" }] } } }))
  const page = parseAgentTranscriptEntryPageResponse({ AgentTranscriptEntryPage: { page: { entry_id: "history:4:6", kind: "tool_call", title: "Ran cargo build", offset: 0, text: "input: {}\n", total_chars: 10 } } }, "history:4:6")
  assert.equal(page.next_offset, undefined)
  assert.throws(() => parseAgentTranscriptEntryPageResponse({ AgentTranscriptEntryPage: { page: { entry_id: "other" } } }, "history:4:6"))
})
