// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { formatSentAt, formatTurnDuration, turnActivitySummary } from "./turn-line.js"

test("RW-C-04 a turn's duration reads as the classic transcript's", () => {
  assert.equal(formatTurnDuration(999), "<1s")
  assert.equal(formatTurnDuration(30_400), "30s")
  assert.equal(formatTurnDuration(72_000), "1m 12s")
  assert.equal(formatTurnDuration(3_723_000), "1h 02m 03s")
})

test("RW-C-04 a settled turn's activity counts each tool call once by kind", () => {
  const tool = (id: string, command: string) => ({ role: "tool", text: JSON.stringify({ id, tool: "shell", status: "completed", input: { command }, output: "ok" }) })
  assert.equal(turnActivitySummary([tool("a", "pnpm test"), tool("a", "pnpm test"), tool("b", "ls"), { role: "reasoning", text: "hm" }, { role: "assistant", text: "done" }]), "Ran 1 command · Listed 1 directory · Thought")
  assert.equal(turnActivitySummary([{ role: "tool", text: "", blob: { callId: "x", title: "Ran command" } }, { role: "tool", text: "", blob: { callId: "y", title: "Ran command" } }]), "Ran 2 commands")
  assert.equal(turnActivitySummary([]), "")
})

// Judges r4: "sent at 11/5/26, 1:25:51 AM" read as a raw machine stamp.
test("UIHC-WORDING a prompt's send time reads as a chat says it: the time today, the day and time before, never seconds", () => {
  const sent = new Date(2026, 10, 5, 13, 25, 51).getTime()
  const today = formatSentAt(sent, new Date(2026, 10, 5, 18, 0).getTime())
  assert.equal(today, new Intl.DateTimeFormat(undefined, { timeStyle: "short" }).format(sent))
  assert.doesNotMatch(today, /51|2026|26/, "no seconds or date today")
  assert.equal(formatSentAt(sent, new Date(2026, 10, 7, 9, 0).getTime()), new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(sent))
})
