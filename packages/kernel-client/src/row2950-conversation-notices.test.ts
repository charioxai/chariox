// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { formatRuntimeNoticeMessage } from "./runtime-notice.js"
import { hydrateSessionHistoryTranscriptEntries } from "./session-history-transcript.js"
import type { SessionHistoryEntry, SessionHistoryPageEntry } from "./kernel-types.js"

const FIVE_STATUS_LINES = [
  "Agent inbox: event 42 delivery uncertain; reconcile before any retry",
  "Wake 'build-check' fired (due 2026-12-28T12:51:00Z)",
  "Wake 'poll-status' fired (due 2026-12-28T12:52:00Z)",
  "Wake alert: watched process is lost/unsettled after bounded retries; survivors may still be running and require operator cleanup",
  "Wake alert: watched process 'cargo' is lost/unsettled; survivors may still be running and require operator cleanup",
] as const

function noticeEntry(
  entryIndex: number,
  text: string,
  noticeKind?: unknown,
  timestampMs = Date.UTC(2026, 11, 28, 12, 30, 0),
): SessionHistoryPageEntry {
  return {
    entry_index: entryIndex,
    fragment_start: 0,
    fragment_end: text.length,
    total_chars: text.length,
    entry: {
      kind: "notice",
      text,
      timestamp_ms: timestampMs,
      ...(noticeKind !== undefined ? { notice_kind: noticeKind as NonNullable<SessionHistoryEntry["notice_kind"]> } : {}),
    } as SessionHistoryEntry,
  }
}

test("row 2950: stored history hides the owner's 5 status lines, unknown kinds, and missing kinds while keeping real error and usage-over without mutating history", () => {
  const stored: SessionHistoryPageEntry[] = [
    noticeEntry(1, FIVE_STATUS_LINES[0], "status"),
    noticeEntry(2, FIVE_STATUS_LINES[1], "status"),
    noticeEntry(3, FIVE_STATUS_LINES[2], "status"),
    noticeEntry(4, FIVE_STATUS_LINES[3], "status"),
    noticeEntry(5, FIVE_STATUS_LINES[4]), // missing notice_kind in old stored history
    noticeEntry(6, "Chariox trusted /work/repo for Claude Code.", "status"),
    noticeEntry(7, "Future status line from a newer kernel.", "future_kind"),
    noticeEntry(8, "Could not send your message: connection timed out.", "error"),
    noticeEntry(9, "Usage limit reached on Work. Resumes at 12:51 UTC.", "error"),
  ]
  const snapshotBefore = JSON.stringify(stored)

  const hydrated = hydrateSessionHistoryTranscriptEntries(stored)
  const texts = hydrated.map((entry) => entry.text)

  for (const hidden of FIVE_STATUS_LINES) {
    assert.equal(texts.includes(hidden), false, `must hide stored line: ${hidden}`)
  }
  assert.equal(texts.some((t) => t.includes("Chariox trusted")), false, "must hide trusted workspace line")
  assert.equal(texts.some((t) => t.includes("Future status line")), false, "must hide unknown notice_kind")
  assert.equal(texts.length, 2, `expected only real error and usage-over, got: ${JSON.stringify(texts)}`)
  assert.equal(texts[0], "Could not send your message: connection timed out.")
  assert.match(texts[1]!, /^Usage limit reached on Work\. Resumes at /i)
  assert.doesNotMatch(texts[1]!, /\bUTC\b/, "usage-over clock must render in local time, not UTC")

  // Stored history itself is never mutated or deleted.
  assert.equal(JSON.stringify(stored), snapshotBefore)
})

test("row 2950: formatRuntimeNoticeMessage converts month-day UTC with and without comma ('Dec 28, 14:21 UTC' and 'Dec 28 14:21 UTC')", () => {
  const refMs = Date.UTC(2026, 11, 28, 12, 30, 0)
  const withComma = formatRuntimeNoticeMessage("Usage is over on Work. Goes on at Dec 28, 14:21 UTC.", {
    timestampMs: refMs,
    timeZone: "Europe/Madrid",
  })
  assert.equal(withComma, "Usage is over on Work. Goes on at 15:21.")
  assert.doesNotMatch(withComma, /\bUTC\b/)

  const nextDayComma = formatRuntimeNoticeMessage("Usage is over on Work. Goes on at Dec 28, 23:20 UTC.", {
    timestampMs: refMs,
    timeZone: "Europe/Madrid",
  })
  assert.equal(nextDayComma, "Usage is over on Work. Goes on at Dec 29 00:20.")

  const withoutComma = formatRuntimeNoticeMessage("Usage is over on Work. Goes on at Dec 28 14:21 UTC.", {
    timestampMs: refMs,
    timeZone: "Europe/Madrid",
  })
  assert.equal(withoutComma, "Usage is over on Work. Goes on at 15:21.")
})
