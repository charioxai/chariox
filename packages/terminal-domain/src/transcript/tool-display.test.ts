// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { parseToolDisplay } from "./tool-display.js"

test("MP-08 tool display mapping accepts a provider tool without a string id and rejects other records", () => {
  const tool = parseToolDisplay(JSON.stringify({ id: null, tool: "shell", status: "running", input: { command: "pwd" } }))
  assert.ok(tool?.title)
  assert.equal(tool.status, "running")
  for (const text of ["not JSON", "null", "[]", "{}", '{"message":"ordinary text"}']) assert.equal(parseToolDisplay(text), null)
})

test("an imported Codex custom tool call titles itself by its name", () => {
  const patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n*** End Patch\n"
  const tool = parseToolDisplay(JSON.stringify({ type: "custom_tool_call", id: "ctc_1", call_id: "call_1", name: "apply_patch", input: patch }))
  assert.match(tool?.title ?? "", /a\.rs/)
})

test("parseToolDisplay caches repeated calls for the same payload and bounds retained bytes", t => {
  const realParse = JSON.parse
  let parses = 0
  JSON.parse = ((...args: Parameters<typeof JSON.parse>) => { parses += 1; return realParse(...args) }) as typeof JSON.parse
  t.after(() => { JSON.parse = realParse })

  const payload = JSON.stringify({ id: "cache-1", tool: "Read", status: "completed", input: { file_path: "/w/src/app.ts" }, output: "ok" })
  const first = parseToolDisplay(payload)
  assert.ok(first)
  for (let i = 0; i < 4; i += 1) assert.equal(parseToolDisplay(payload), first)
  assert.equal(parses, 1, "repeated calls with identical tool text reuse the cached display")

  // Invalid non-JSON payloads also reuse the cached null without re-throwing inside JSON.parse.
  parses = 0
  const invalid = "plain tool log output not json"
  assert.equal(parseToolDisplay(invalid), null)
  assert.equal(parseToolDisplay(invalid), null)
  assert.equal(parses, 1, "invalid text is parsed once and cached as null")

  // Oversized payloads (>512 KiB) reuse the 1-slot recent cache across back-to-back calls
  // without displacing normal LRU entries.
  parses = 0
  const huge = JSON.stringify({ id: "huge-1", tool: "Read", status: "completed", input: { file_path: "/w/big.png" }, output: "x".repeat(600_000) })
  const hugeFirst = parseToolDisplay(huge)
  assert.ok(hugeFirst)
  assert.equal(parseToolDisplay(huge), hugeFirst)
  assert.equal(parses, 1, "oversized payload hits the single-slot recent cache")
  assert.equal(parseToolDisplay(payload), first, "normal LRU entry survives an oversized payload")
  assert.equal(parses, 1, "normal LRU entry remained warm")

  // Flooding beyond the entry/byte cap evicts old entries rather than growing unbounded.
  for (let i = 0; i < 300; i += 1) {
    parseToolDisplay(JSON.stringify({ id: `flood-${i}`, tool: "Read", status: "completed", input: { file_path: `/w/f${i}.ts` } }))
  }
  parses = 0
  parseToolDisplay(payload)
  assert.equal(parses, 1, "oldest entry was evicted once the LRU cap was exceeded")
})
