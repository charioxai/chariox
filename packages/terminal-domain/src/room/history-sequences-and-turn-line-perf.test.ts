// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { expandHistoryPageSequences } from "./history-page-sequences.js"
import { formatSentAt } from "../transcript/turn-line.js"
import { turnActivitySummary } from "../transcript/turn-activity-summary.js"

test("expandHistoryPageSequences reuses TextEncoder/TextDecoder across rows and validates boundaries and Unicode scalar counts", () => {
  const RealEncoder = globalThis.TextEncoder
  const RealDecoder = globalThis.TextDecoder
  let encoderCreations = 0
  let decoderCreations = 0

  class SpyEncoder extends RealEncoder {
    constructor() { super(); encoderCreations++ }
  }
  class SpyDecoder extends RealDecoder {
    constructor(...args: ConstructorParameters<typeof RealDecoder>) { super(...args); decoderCreations++ }
  }
  Object.assign(globalThis, { TextEncoder: SpyEncoder, TextDecoder: SpyDecoder })

  try {
    const encoder = new RealEncoder()
    const chunks = Array.from({ length: 40 }, (_, i) => i % 5 === 0 ? `🚀 row ${i}\n` : `line ${i}\n`)
    const text = chunks.join("")
    const byteLengths = chunks.map(chunk => encoder.encode(chunk).byteLength)
    const totalChars = [...text].length
    const page = {
      entry_index: 100,
      sequence_end: 139,
      sequence_byte_lengths: byteLengths,
      fragment_start: 0,
      fragment_end: totalChars,
      total_chars: totalChars,
      entry: { kind: "provider_output", text },
    }

    encoderCreations = 0
    decoderCreations = 0
    const first = expandHistoryPageSequences(page) as Array<{
      readonly entry_index: number
      readonly fragment_start: number
      readonly fragment_end: number
      readonly total_chars: number
      readonly sequence_byte_lengths?: unknown
      readonly entry: { readonly text: string }
    }>
    const second = expandHistoryPageSequences(page)

    assert.equal(first.length, 40)
    assert.equal(second.length, 40)
    assert.equal(first[0]!.entry_index, 100)
    assert.equal(first[0]!.entry.text, "🚀 row 0\n")
    assert.equal(first[0]!.total_chars, [..."🚀 row 0\n"].length, "astral emoji counts as 1 Unicode scalar value")
    assert.equal(first[0]!.fragment_end, first[0]!.total_chars)
    assert.equal("sequence_byte_lengths" in first[0]!, false)
    assert.equal(first[39]!.entry_index, 139)
    assert.ok(encoderCreations <= 1, `expected <= 1 TextEncoder creation, got ${encoderCreations}`)
    assert.ok(decoderCreations <= 1, `expected <= 1 TextDecoder creation, got ${decoderCreations}`)

    // Malformed byte length sum still throws the exact error.
    assert.throws(
      () => expandHistoryPageSequences({ ...page, sequence_byte_lengths: [...byteLengths.slice(0, -1), byteLengths.at(-1)! + 1] }),
      /malformed terminal output sequence range/,
    )
    // Invalid UTF-8 boundary split (cutting inside the 4-byte 🚀 emoji) still fails fatal UTF-8 decode.
    assert.throws(
      () => expandHistoryPageSequences({
        entry_index: 1,
        sequence_end: 2,
        sequence_byte_lengths: [2, 2],
        fragment_start: 0,
        fragment_end: 1,
        total_chars: 1,
        entry: { kind: "provider_output", text: "🚀" },
      }),
    )
  } finally {
    Object.assign(globalThis, { TextEncoder: RealEncoder, TextDecoder: RealDecoder })
  }
})

test("formatSentAt avoids Date.prototype.toDateString allocations and turnActivitySummary preserves deduplication without wasted parses", () => {
  const origToDateString = Date.prototype.toDateString
  let toDateStringCalls = 0
  Date.prototype.toDateString = function (this: Date) {
    toDateStringCalls++
    return origToDateString.call(this)
  }

  try {
    const now = new Date(2026, 11, 15, 14, 30, 0).getTime()
    const earlierToday = new Date(2026, 11, 15, 9, 15, 0).getTime()
    const yesterday = new Date(2026, 11, 14, 23, 45, 0).getTime()
    for (let i = 0; i < 10; i++) {
      const sameDay = formatSentAt(earlierToday, now)
      const prevDay = formatSentAt(yesterday, now)
      assert.ok(sameDay.length > 0)
      assert.ok(prevDay.length > sameDay.length, "previous day includes date as well as time")
    }
    assert.equal(toDateStringCalls, 0, "formatSentAt does not allocate Date.prototype.toDateString() strings")
  } finally {
    Date.prototype.toDateString = origToDateString
  }

  // Tool deduplication by id still works and non-id payloads skip extra JSON.parse in callIdOf.
  const summary = turnActivitySummary([
    { role: "tool", text: JSON.stringify({ id: "call-1", tool: "Read", input: { path: "a.ts" } }) },
    { role: "tool", text: JSON.stringify({ id: "call-1", tool: "Read", input: { path: "a.ts" }, output: "ok" }) },
    { role: "tool", text: JSON.stringify({ tool: "Bash", input: { command: "ls" } }) },
    { role: "reasoning", text: "thinking" },
  ])
  assert.equal(summary, "Read 1 file · Listed 1 directory · Thought")
})
