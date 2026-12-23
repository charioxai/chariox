// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared iOS-style relative timestamp formatter (Today / Yesterday / weekday / date + HH:MM)
// used by Recents and Notification Center (Rows 1240 & 1408).
const MS_PER_DAY = 86_400_000
let weekdayFormat: Intl.DateTimeFormat | undefined
let sameYearFormat: Intl.DateTimeFormat | undefined
let otherYearFormat: Intl.DateTimeFormat | undefined

function clockTime(date: Date): string {
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`
}

function localCalendarDayNumber(date: Date): number {
  return Math.floor(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / MS_PER_DAY)
}

/**
 * Formats a positive millisecond timestamp in Recents' relative format:
 * - Same local day: "Today, 11:42"
 * - Previous local day: "Yesterday, 09:15"
 * - 2–6 local days ago: "Sunday, 18:05"
 * - Older (same year): "Nov 26, 14:20"
 * - Older (other year): "Dec 18, 2025, 08:05"
 * Returns null for missing/non-positive/invalid timestamps.
 */
export function formatRecentTimestamp(ms: number, nowMs: number = Date.now()): string | null {
  if (!Number.isFinite(ms) || ms <= 0 || !Number.isFinite(nowMs)) return null
  const date = new Date(ms)
  const now = new Date(nowMs)
  const time = clockTime(date)
  const dayDiff = localCalendarDayNumber(now) - localCalendarDayNumber(date)
  if (dayDiff === 0) return `Today, ${time}`
  if (dayDiff === 1) return `Yesterday, ${time}`
  if (dayDiff >= 2 && dayDiff <= 6) {
    weekdayFormat ??= new Intl.DateTimeFormat(undefined, { weekday: "long" })
    return `${weekdayFormat.format(date)}, ${time}`
  }
  const formatter = date.getFullYear() === now.getFullYear()
    ? (sameYearFormat ??= new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" }))
    : (otherYearFormat ??= new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" }))
  return `${formatter.format(date)}, ${time}`
}
