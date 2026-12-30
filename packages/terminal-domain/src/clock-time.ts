// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Re-exports the single shared 24-hour local time formatter from @chariox/kernel-client.
export {
  clockTime,
  clockTimeWithSeconds,
  compactLocalDateTime,
  dateAndClockTime,
  dayAndClockTime,
  dayMonth,
  exactDateTime,
  formatCalendarRange,
  formatCalendarReminderBody,
  formatCalendarStart,
  formatLocalClockOrDay,
  formatWaitClock,
  weekdayAndClockTime,
} from "@chariox/kernel-client/local-clock"

const clock = { hour: "2-digit", minute: "2-digit" } as const

/** Quiet hours mirror the native time input, which follows the browser locale. */
export function formatQuietHoursClock(hour: number, minute: number, locale?: string): string {
  return new Intl.DateTimeFormat(locale, clock).format(new Date(2000, 0, 1, hour, minute))
}
