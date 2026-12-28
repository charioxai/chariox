// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { clockTime, dateAndClockTime } from "../clock-time.js"

let cachedDayStart = Number.NaN
let cachedDayEnd = Number.NaN

function isSameLocalDay(timestampMs: number, nowMs: number): boolean {
  if (!(nowMs >= cachedDayStart && nowMs < cachedDayEnd)) {
    const now = new Date(nowMs)
    const year = now.getFullYear(), month = now.getMonth(), day = now.getDate()
    cachedDayStart = new Date(year, month, day).getTime()
    cachedDayEnd = new Date(year, month, day + 1).getTime()
  }
  return timestampMs >= cachedDayStart && timestampMs < cachedDayEnd
}

/** When a prompt was sent, as a chat says it: the time for today, the day and time before that. */
export function formatSentAt(timestampMs: number, nowMs = Date.now()): string {
  return isSameLocalDay(timestampMs, nowMs) ? clockTime(timestampMs) : dateAndClockTime(timestampMs)
}

export function formatTurnDuration(durationMs: number): string {
  if (durationMs > 0 && durationMs < 1_000) return "<1s"
  const totalSeconds = Math.floor(durationMs / 1000)
  if (totalSeconds < 60) return `${totalSeconds}s`
  const hours = Math.floor(totalSeconds / 3600)
  const minutes = Math.floor((totalSeconds % 3600) / 60)
  const seconds = totalSeconds % 60
  if (hours > 0) return `${hours}h ${String(minutes).padStart(2, "0")}m ${String(seconds).padStart(2, "0")}s`
  return `${minutes}m ${String(seconds).padStart(2, "0")}s`
}
