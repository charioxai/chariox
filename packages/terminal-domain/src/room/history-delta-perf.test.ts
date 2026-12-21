// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { parseSessionHistoryOutlineResponse } from "./history.js"
import { parseToolSnapshotRecord } from "../transcript/tool-call-records.js"

test("parseSessionHistoryOutlineResponse preserves turn, entries, and blobs identity across streaming deltas", () => {
  const initial = parseSessionHistoryOutlineResponse({
    SessionHistoryOutline: {
      agents: [{
        agent_id: "a1",
        turns: [
          {
            turn_id: "t1",
            started_at_ms: 1000,
            lifecycle: "completed",
            outcome: { kind: "completed", retryable: false, reason: "" },
            summary: { entry_index: 2, entry: { kind: "provider_output", text: "Done." } },
            entries: [{ entry_index: 1, entry: { kind: "user_prompt", text: "Hi" } }],
            blobs: [{
              blob_id: "b1", kind: "tool_group", title: "Tools", summary: "1 call",
              sequence_start: 1, sequence_end: 2, entry_count: 1, total_chars: 10, timestamp_ms: 1001,
            }],
          },
          {
            turn_id: "t2",
            started_at_ms: 2000,
            lifecycle: "open",
            summary: { entry_index: 4, entry: { kind: "provider_output", text: "Hello" } },
            entries: [{ entry_index: 3, entry: { kind: "user_prompt", text: "Next" } }],
            blobs: [],
          },
        ],
      }],
    },
  })
  const baseAgent = initial.agents![0]!
  const bases = new Map([[baseAgent.agent_id, baseAgent]])

  // Wire indices for initial turns:
  // t1: header=0, summary=1, entries[0]=2, blobs[0]=3
  // t2: header=4, summary=5, entries[0]=6 (blobs empty)
  const streamed = parseSessionHistoryOutlineResponse({
    SessionHistoryOutline: {
      agents: [{
        agent_id: "a1",
        turn_deltas: [
          { header: 0, summary: 1, entries: [2], blobs: [3] },
          { header: 4, summary: { append_to: 5, suffix: { entry_index: 4, entry: { kind: "provider_output", text: " world" } } }, entries: [6], blobs: [] },
        ],
      }],
    },
  }, bases)

  const nextTurns = streamed.agents![0]!.turns!
  const prevTurns = baseAgent.turns!
  assert.equal(nextTurns[0], prevTurns[0], "unchanged historical turn keeps exact object reference")
  assert.equal(nextTurns[0]!.entries, prevTurns[0]!.entries, "unchanged historical turn keeps entries array reference")
  assert.equal(nextTurns[0]!.blobs, prevTurns[0]!.blobs, "unchanged historical turn keeps blobs array reference")
  assert.equal((nextTurns[1]!.summary as { entry: { text: string } }).entry.text, "Hello world")
  assert.equal(nextTurns[1]!.entries, prevTurns[1]!.entries, "streaming turn keeps unchanged entries array reference")
  assert.equal(nextTurns[1]!.blobs, prevTurns[1]!.blobs, "streaming turn keeps unchanged blobs array reference")

  // Identical delta keeps the exact turns array reference.
  const unchanged = parseSessionHistoryOutlineResponse({
    SessionHistoryOutline: {
      agents: [{
        agent_id: "a1",
        turn_deltas: [
          { header: 0, summary: 1, entries: [2], blobs: [3] },
          { header: 4, summary: 5, entries: [6], blobs: [] },
        ],
      }],
    },
  }, bases)
  assert.equal(unchanged.agents![0]!.turns, prevTurns, "fully unchanged delta keeps exact turns array reference")

  // Unknown future outcome kinds and extra fields are still normalized.
  const normalized = parseSessionHistoryOutlineResponse({
    SessionHistoryOutline: {
      agents: [{
        agent_id: "a1",
        turns: [{
          turn_id: "t3",
          started_at_ms: 3000,
          lifecycle: "failed",
          outcome: { kind: "future_error", retryable: true, reason: "try later", extra: "drop" },
        }],
      }],
    },
  })
  assert.deepEqual(normalized.agents![0]!.turns![0]!.outcome, { kind: "unknown", retryable: true, reason: "try later" })
})

test("parseToolSnapshotRecord skips JSON.parse for non-JSON text and parses prefixed JSON in one attempt", () => {
  const origParse = JSON.parse
  let parseCalls = 0
  JSON.parse = ((...args: Parameters<typeof JSON.parse>) => {
    parseCalls++
    return origParse(...args)
  }) as typeof JSON.parse

  try {
    assert.equal(parseToolSnapshotRecord("plain text without any json"), null)
    assert.equal(parseCalls, 0, "plain text without braces never invokes JSON.parse")

    parseCalls = 0
    const prefixed = parseToolSnapshotRecord('Tool call: {"call_id":"c1","tool":"read"}')
    assert.deepEqual(prefixed, { call_id: "c1", tool: "read" })
    assert.equal(parseCalls, 1, "prefixed JSON parses in 1 attempt without throwing on the prefix")

    parseCalls = 0
    const direct = parseToolSnapshotRecord('{"call_id":"c2","tool":"write"}')
    assert.deepEqual(direct, { call_id: "c2", tool: "write" })
    assert.equal(parseCalls, 1)
  } finally {
    JSON.parse = origParse
  }
})
